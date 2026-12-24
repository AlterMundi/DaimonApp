#!/bin/bash
# deploy-topic.sh REL N              install release REL's staged config (entry.json.next-REL, <MCP>.next-REL) for Topic N
#                                    at its first idle moment; paths name REL directly (pinned, `current` untouched)
# deploy-topic.sh REL --rollback N   put Topic N back on what it ran before REL (binary and config together)
# deploy-topic.sh REL --open N       start Topic N, which does not run: a new one, or one that --close stopped. Installs its staged config and
#                                    its two staged units (UNIT.next-REL), all in its state directory. If it does not come back open, it is
#                                    stopped and its units are removed; its state stays. open_topic.py stages it, and calls this
# deploy-topic.sh REL --close N      stop Topic N and keep it from starting with the host, if it is idle now (exit 3 if not). Its state and units stay
# Never cuts a turn or native work: waits for two idle readings 3 s apart with no unfinished turn, no unpublished
# delivery, no background work the harness reported, no process under the native harness other than its MCP
# servers and helpers (a running shell command, a background terminal), and no native turn or subagent without its
# final message (topic-unfinished.py). What cannot be read counts as busy. Nothing is killed. The unit is
# KillMode=process: detached work (tmux, nohup, setsid) in its cgroup survives the restart.
# BUSY_ONLY=1 prints what the gate sees now and exits; it changes nothing.
# Order: stop, then write the files, then start the relay, and the entry once the relay listens. What is staged is checked before the wait and the stop.
# The one way a Topic's entry is armed, started and checked, with topic-switch.sh: the relay of the release is pinned in its unit and
# starts first; a session counts as open only when its adapter stays up; and both ways back, by hand and after a failed start, first ask `daimon-entry rollback-check`. A blocker leaves REL running.
# After a switch that ended well, the old backups of the Topic share the workspace files that are the same; none is deleted (dedupe_backups.py).
# On a session that does not come back open, it restores the previous entry.json, MCP list and unit and starts again.
set -u
export XDG_RUNTIME_DIR=/run/user/$(id -u)
HERE=$(dirname "$(readlink -f "$0")")
R=${DAIMON_CORE_RELEASES:-/srv/development/debian/releases/daimon-core}
U=$HOME/.config/systemd/user
REL=$1; shift
[ -d "$R/$REL/bin" ] || { echo "no release $REL"; exit 2; }
LOG=$R/deploy-log.txt
ROLL= OPEN= CLOSE=
case "$1" in --rollback) ROLL=1; shift;; --open) OPEN=1; shift;; --close) CLOSE=1; shift;; esac
N=$1 TARGET=$REL
S=$HOME/.local/state/daimon-$N
MCP=mcp-servers.json; [ "$N" = ratios ] && MCP=mcp-servers.codex.json
CONF=$S/entry.json; [ -n "$OPEN" ] && CONF=$S/entry.json.next-$REL
[ -f "$CONF" ] || { echo "missing $CONF; nothing changed"; exit 2; }
P=$(python3 -I -c "import json;print(json.load(open('$CONF'))['status'].split(':')[1])")
CONV=$(python3 -I -c "import json;print(json.load(open('$CONF'))['conversation']['id'])")
obs() { curl -s --max-time 5 http://127.0.0.1:$P/v1/observe; }
turns_busy() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(sum(1 for t in d['turns'] if t.get('state')!='finished')+sum(1 for x in d['deliveries'] if x['state'].get('state') not in ('published','uncertain')))" 2>/dev/null || echo 99; }
# Processes the entry tracks (/v1/health processes), except the harness itself (codex app-server, the Claude
# bridge supervisor), which stays up while the Topic is idle. An unreadable record counts as busy.
procs_busy() { curl -s --max-time 5 http://127.0.0.1:$P/v1/health | python3 -I -c "
import json,sys
n=0
for p in json.load(sys.stdin)['processes'] or []:
    try: c=open('/proc/%d/cmdline'%p['pid']).read().replace('\0',' ')
    except FileNotFoundError: continue
    except Exception: n+=1; continue
    n+=not (' app-server' in c or 'agent-sdk-bridge.mjs' in c)
print(n)" 2>/dev/null || echo 99; }
# The session's own turn and its subagents have no process of their own: the harness's transcripts tell.
unfinished() {
  local who n
  who=$(obs | python3 -I -c "import json,sys;d=json.load(sys.stdin);c=next(c for c in d['conversations'] if c['id']=='$CONV');print(c['harness'],c['native_session'])" 2>/dev/null)
  [ -n "$who" ] || { echo 99; return; }
  n=$(python3 -I "${DAIMON_TOPIC_UNFINISHED:-$R/topic-unfinished.py}" $who "$(main_pid)" ${VERBOSE:+-v})
  echo "${n:-99}"
}
stopped() { [ "$(systemctl --user show -p ActiveState --value daimon-$N)" = inactive ] || [ "$(main_pid)" = 0 ]; }
main_pid() { systemctl --user show -p MainPID --value daimon-$N; }
# Work under the native harness that is not its MCP servers or helpers: a shell command or a background terminal.
native_busy() {
  local main n=0 p all
  main=$(main_pid)
  [ "${main:-0}" -gt 0 ] && [ -d /proc/$main ] || { echo 99; return; }
  all=$(pstree -p "$main" 2>/dev/null | grep -o '([0-9]*)' | tr -d '()')
  [ -n "$all" ] || { echo 99; return; }
  for p in $all; do
    case "$(cat /proc/$p/comm 2>/dev/null)" in bash|sh|zsh|dash) n=$((n+1)); continue;; esac # whatever it runs
    case "$({ tr '\0' ' ' </proc/$p/cmdline; } 2>/dev/null)" in
      *daimon-entry*|*daimon-*-adapter*|*app-server*|*codex-code-mode-host*|*mcp*|*dmk_*|*daimon_drive*|*curate*|*/node\ *agent-sdk*|*sccache*|"") ;;
      *) n=$((n+1));;
    esac
  done
  echo $n
}
busy() { echo $(( $(turns_busy) + $(procs_busy) + $(native_busy) + $(unfinished) )); }
state() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(next((c.get('session_state') for c in d['conversations'] if c['id']=='$CONV'),'missing'))" 2>/dev/null || echo unreachable; }
log() { echo "$(date -u +%FT%TZ) $N: $*" | tee -a $LOG; }
. "$HERE/topic-switch.sh"
[ "${BUSY_ONLY:-}" = 1 ] && { echo "turns+deliveries=$(turns_busy) processes=$(procs_busy) native=$(native_busy) unfinished=$(unfinished)"; exit 0; }
if [ -n "$ROLL" ]; then need="$S/entry.json.before-$REL $S/$MCP.before-$REL $U/daimon-$N.service.before-$REL $U/daimon-$N-relay.service.before-$REL"
elif [ -n "$CLOSE" ]; then need=
elif [ -n "$OPEN" ]; then need="$S/entry.json.next-$REL $S/$MCP.next-$REL $S/daimon-$N.service.next-$REL $S/daimon-$N-relay.service.next-$REL"
else need="$S/entry.json.next-$REL $S/$MCP.next-$REL"; fi
for f in $need; do [ -f $f ] || { log "missing $f; nothing changed"; exit 2; }; done
if [ -n "$OPEN" ]; then
  stopped && [ "$(relay_pid)" = 0 ] || { log "it runs already; nothing changed"; exit 2; }
elif [ -n "$CLOSE" ]; then
  for _ in 1 2; do [ "$(busy)" = 0 ] || { log "not closed: it is not idle"; exit 3; }; sleep 3; done
  systemctl --user stop daimon-$N daimon-$N-relay
  stopped || { log "the entry did not stop"; systemctl --user start daimon-$N-relay daimon-$N; exit 1; }
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  log "closed: its state and units stay"; exit 0
fi
[ -n "$OPEN" ] || { idle=0; while [ $idle -lt 2 ]; do if [ "$(busy)" = 0 ]; then idle=$((idle+1)); else idle=0; fi; [ $idle -lt 2 ] && sleep 3; done; }
goal=$(python3 -I -c "
import sqlite3,json;c=sqlite3.connect('file:$S/core/core.sqlite?mode=ro',uri=True)
r=c.execute(\"select body from docs where kind='goal' and id=?\",('$CONV',)).fetchone();print(json.loads(r[0]).get('status') if r else 'none')" 2>/dev/null)
systemctl --user stop daimon-$N daimon-$N-relay
# Nothing is written under a running entry.
stopped || {
  log "the entry did not stop; nothing written"; systemctl --user start daimon-$N-relay daimon-$N; exit 1; }
if [ -n "$ROLL" ] && ! way_back_ok; then
  log "NOT rolled back: $REL goes on. Settle what is above, or WAY_BACK_ACCEPTED=\"reason\""
  start_relay $REL; systemctl --user start daimon-$N; exit 1
fi
# One that opens again on another release is copied too, as it is before any change of release.
{ [ -n "$OPEN" ] && { [ ! -d $S/core ] || grep -qF "/$REL/bin/" $S/entry.json; }; } || cp -a $S/core $S/backup-$(date -u +%Y%m%d%H%M)-core-$REL
if [ -n "$ROLL" ]; then
  log "rollback from $REL (goal=$goal)"
  cp -a $S/entry.json $S/entry.json.rolled-back-$REL
  cp -a $S/entry.json.before-$REL $S/entry.json
  cp -a $S/$MCP.before-$REL $S/$MCP
  cp -a $U/daimon-$N.service.before-$REL $U/daimon-$N.service
  cp -a $U/daimon-$N-relay.service.before-$REL $U/daimon-$N-relay.service
elif [ -n "$OPEN" ]; then
  log "open with $REL"
  for f in entry.json $MCP; do install -m 0600 $S/$f.next-$REL $S/$f.new && mv -f $S/$f.new $S/$f; done
  mkdir -p $U; for u in daimon-$N daimon-$N-relay; do install -m 0644 $S/$u.service.next-$REL $U/$u.service; done
else
  log "install $REL, paths -> $TARGET (goal=$goal)"
  cp -a $S/entry.json $S/entry.json.before-$REL
  cp -a $S/$MCP $S/$MCP.before-$REL
  cp -a $U/daimon-$N.service $U/daimon-$N.service.before-$REL
  cp -a $U/daimon-$N-relay.service $U/daimon-$N-relay.service.before-$REL
  install -m 0600 $S/entry.json.next-$REL $S/entry.json.new && mv -f $S/entry.json.new $S/entry.json
  install -m 0600 $S/$MCP.next-$REL $S/$MCP.new && mv -f $S/$MCP.new $S/$MCP
  sed -i -E "s#/daimon-core/[^/ ]+/bin/daimon-entry#/daimon-core/$TARGET/bin/daimon-entry#" $U/daimon-$N.service
  sed -i -E "s#/daimon-core/[^/ ]+/scripts/telegram_relay\.py#/daimon-core/$TARGET/scripts/telegram_relay.py#" $U/daimon-$N-relay.service
fi
systemctl --user daemon-reload
[ "$goal" = active ] && log "goal: $("${DAIMON_RESTORE_GOAL:-$HOME/.local/state/daimon-rewrite/switch/restore-goal.py}" $S/core/core.sqlite $CONV 2>&1)"
# The release the relay's unit names now (`current` for one from before this release).
relay_release() { local f; f=$(readlink -f "$(grep -o -m1 '/[^ ]*/scripts/telegram_relay\.py' $U/daimon-$N-relay.service)"); f=${f#"$R"/}; echo "${f%%/*}"; }
st=unknown
if start_relay "$(relay_release)"; then systemctl --user start daimon-$N; tries=30; else st=relay-not-started tries=0; fi
for i in $(seq 1 $tries); do sleep 3; st=$(state); [ "$st" = open ] && break; done
[ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
log "$(systemctl --user is-active daimon-$N daimon-$N-relay | tr '\n' ' ') session=$st exe=$(readlink /proc/$(systemctl --user show -p MainPID --value daimon-$N)/exe) health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 300)"
if [ -n "$OPEN" ] && [ "$st" = open ]; then systemctl --user enable daimon-$N-relay daimon-$N 2>/dev/null; fi
if [ -n "$OPEN" ] && [ "$st" != open ]; then
  log "FAIL: session=$st; not open: stopped, and its units removed"
  systemctl --user stop daimon-$N daimon-$N-relay
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload
  stopped || log "the entry did not stop"
  exit 1
fi
if [ "$st" != open ] && [ -z "$ROLL" ]; then
  log "FAIL: session=$st; restoring the previous entry.json, $MCP and unit"
  systemctl --user stop daimon-$N daimon-$N-relay
  stopped || { log "the entry did not stop; nothing restored"; exit 1; }
  way_back_ok || {
    log "NOT restored: $REL is started again as it was; it needs a look now. Settle what is above, then --rollback, or WAY_BACK_ACCEPTED=\"reason\""
    start_relay $REL; systemctl --user start daimon-$N; exit 1; }
  cp -a $S/entry.json $S/entry.json.failed-$REL
  cp -a $S/entry.json.before-$REL $S/entry.json
  cp -a $S/$MCP.before-$REL $S/$MCP
  cp -a $U/daimon-$N.service.before-$REL $U/daimon-$N.service
  cp -a $U/daimon-$N-relay.service.before-$REL $U/daimon-$N-relay.service
  systemctl --user daemon-reload
  start_relay "$(relay_release)"; systemctl --user start daimon-$N
  st=unknown; for i in $(seq 1 30); do sleep 3; st=$(state); [ "$st" = open ] && break; done
  [ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
  log "restored: session=$st health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 200)"
  exit 1
fi
[ "$st" = open ] || exit 1
join_backups
