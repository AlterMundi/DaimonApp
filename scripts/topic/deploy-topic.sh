#!/bin/bash
# deploy-topic.sh REL N              install release REL's staged config (entry.json.next-REL, <MCP>.next-REL) for Topic N
#                                    at its first idle moment; paths name REL directly (pinned, `current` untouched)
#                                    On a Topic that runs REL already: only its new config. The way back to before REL stays as it was
# deploy-topic.sh REL --rollback N   put Topic N back on what it ran before REL (binary and config together)
# deploy-topic.sh REL --open N       start Topic N, which does not run: a new one, or one that --close stopped. Installs its staged config and
#                                    its two staged units (UNIT.next-REL), all in its state directory. If it does not come back open, it is
#                                    stopped and its units are removed; its state stays. open_topic.py stages it, and calls this. One whose entry
#                                    runs already (an opening that was cut) is only checked. Exit 5: what it ran last does not let REL take over
# deploy-topic.sh REL --close N      stop Topic N and keep it from starting with the host, if it is idle now (exit 3 if not). Its state and units stay
# One act at a time on a Topic: each of these holds its lock (STATE/switch.lock) from its first check to its end. Exit 4: another act has it.
# Never cuts a turn or native work: waits for two idle readings 3 s apart with no unfinished turn, no unpublished
# delivery, no background work the harness reported, no process under the native harness other than its MCP
# servers and helpers (a running shell command, a background terminal), and no native turn or subagent without its
# final message (topic-unfinished.py, the one beside this script; DAIMON_TOPIC_UNFINISHED names another). What cannot be
# read counts as busy. Nothing is killed. The unit is
# KillMode=process: detached work (tmux, nohup, setsid) in its cgroup survives the restart.
# BUSY_ONLY=1 prints what the gate sees now and exits; it changes nothing.
# A copy or a write that fails stops the change: the Topic goes on with what it had, and a copy that is not whole is no backup.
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
main_pid() { systemctl --user show -p MainPID --value daimon-$N; }
log() { echo "$(date -u +%FT%TZ) $N: $*" | tee -a $LOG; }
. "$HERE/topic-switch.sh"
[ -d "$S" ] || { echo "missing $S; nothing changed"; exit 2; }
[ "${BUSY_ONLY:-}" = 1 ] || lock_topic "$([ -n "$OPEN" ] && echo 0 || echo "${DAIMON_LOCK_SECONDS:-60}")" || { log "another act on this Topic goes on; nothing changed"; exit 4; }
RUNS=; [ -n "$OPEN" ] && [ "$(main_pid)" -gt 0 ] 2>/dev/null && RUNS=1
CONF=$S/entry.json; [ -n "$OPEN" ] && [ -z "$RUNS" ] && CONF=$S/entry.json.next-$REL
[ -f "$CONF" ] || { echo "missing $CONF; nothing changed"; exit 2; }
P=$(python3 -I -c "import json;print(json.load(open('$CONF'))['status'].split(':')[1])")
CONV=$(python3 -I -c "import json;print(json.load(open('$CONF'))['conversation']['id'])")
obs() { curl -s --max-time 5 http://127.0.0.1:$P/v1/observe; }
turns_busy() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(sum(1 for t in d['turns'] if t.get('state')!='finished')+sum(1 for x in d['deliveries'] if x['state'].get('state') not in ('published','uncertain','resolved')))" 2>/dev/null || echo 99; }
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
  n=$(python3 -I "${DAIMON_TOPIC_UNFINISHED:-$HERE/topic-unfinished.py}" $who "$(main_pid)" ${VERBOSE:+-v})
  echo "${n:-99}"
}
stopped() { [ "$(systemctl --user show -p ActiveState --value daimon-$N)" = inactive ] || [ "$(main_pid)" = 0 ]; }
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
[ "${BUSY_ONLY:-}" = 1 ] && { echo "turns+deliveries=$(turns_busy) processes=$(procs_busy) native=$(native_busy) unfinished=$(unfinished)"; exit 0; }
if [ -n "$ROLL" ]; then need="$S/entry.json.before-$REL $S/$MCP.before-$REL $U/daimon-$N.service.before-$REL $U/daimon-$N-relay.service.before-$REL"
elif [ -n "$CLOSE$RUNS" ]; then need=
elif [ -n "$OPEN" ]; then need="$S/entry.json.next-$REL $S/$MCP.next-$REL $S/daimon-$N.service.next-$REL $S/daimon-$N-relay.service.next-$REL"
else need="$S/entry.json.next-$REL $S/$MCP.next-$REL"; fi
for f in $need; do [ -f $f ] || { log "missing $f; nothing changed"; exit 2; }; done
# The release the relay's unit names now (`current` for one from before this release).
relay_release() { local f; f=$(readlink -f "$(grep -o -m1 '/[^ ]*/scripts/telegram_relay\.py' $U/daimon-$N-relay.service)"); f=${f#"$R"/}; echo "${f%%/*}"; }
go_on() { start_relay "$(relay_release)"; systemctl --user start daimon-$N; }
# Its four files. One is replaced whole or not at all.
FILES="$S/entry.json $S/$MCP $U/daimon-$N.service $U/daimon-$N-relay.service"
put() { cp -a "$1" "$2.new" && mv -f "$2.new" "$2"; }
save_files() { local f; for f in $FILES; do put $f $f.$1 || return 1; done; }
back_files() { local f; for f in $FILES; do put $f.$1 $f || return 1; done; }
# The whole core/, as it is with the entry stopped.
copy_core() {
  local to part=$S/copying-core-$REL
  to=$S/backup-$(date -u +%Y%m%d%H%M)-core-$REL; [ -e "$to" ] && to=$S/backup-$(date -u +%Y%m%d%H%M%S)-core-$REL
  rm -rf "${part:?}"
  cp -a $S/core "$part" && mv -T "$part" "$to" && return 0
  rm -rf "${part:?}"; log "core/ could not be copied; that copy is removed"; return 1
}
# What an entry that stopped has not finished: a turn, a message the harness did not take, an answer not published.
owed() { python3 -I "$HERE/owed.py" $S/core/core.sqlite 2>/dev/null || echo 99; }
if [ -n "$CLOSE" ]; then
  # What it keeps unsent (after a Stop, say) is no work of now, but it is not stopped with it: it would be started again at once, each time.
  [ "$(owed)" = 0 ] || { log "not closed: it has something that it did not finish"; exit 3; }
  { [ "$(busy)" = 0 ] && sleep 3 && [ "$(busy)" = 0 ]; } || { log "not closed: it is not idle"; exit 3; }
  systemctl --user stop daimon-$N daimon-$N-relay
  stopped || { log "the entry did not stop"; go_on; exit 1; }
  # Something came between the last look and the stop: it goes on with it.
  [ "$(owed)" = 0 ] || { log "not closed: something came while it stopped"; go_on; exit 3; }
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  log "closed: its state and units stay"; exit 0
fi
[ -n "$OPEN" ] || { idle=0; while [ $idle -lt 2 ]; do if [ "$(busy)" = 0 ]; then idle=$((idle+1)); else idle=0; fi; [ $idle -lt 2 ] && sleep 3; done; }
goal=$(python3 -I -c "
import sqlite3,json;c=sqlite3.connect('file:$S/core/core.sqlite?mode=ro',uri=True)
r=c.execute(\"select body from docs where kind='goal' and id=?\",('$CONV',)).fetchone();print(json.loads(r[0]).get('status') if r else 'none')" 2>/dev/null)
if [ -n "$RUNS" ]; then
  log "it runs already: only checked"
else
  systemctl --user stop daimon-$N daimon-$N-relay
  # Nothing is written under a running entry.
  stopped || { log "the entry did not stop; nothing written"; [ -n "$OPEN" ] || go_on; exit 1; }
  # What it ran last, for one that opens again.
  WAS=; [ -n "$OPEN" ] && [ -d $S/core ] && [ -f $S/entry.json ] && WAS=$(grep -o -m1 "$R/[^/\"]*/bin/" $S/entry.json) && WAS=${WAS#"$R"/} && WAS=${WAS%/bin/}
  if [ -n "$ROLL" ]; then
    way_back_ok || { log "NOT rolled back: $REL goes on. Settle what is above, or WAY_BACK_ACCEPTED=\"reason\""; go_on; exit 1; }
    copy_core && save_files rolled-back-$REL || { log "NOT rolled back: $REL goes on"; go_on; exit 1; }
    log "rollback from $REL (goal=$goal)"
    back_files before-$REL || { log "NOT rolled back: a file could not be written; $REL goes on"; back_files rolled-back-$REL; systemctl --user daemon-reload; go_on; exit 1; }
  elif [ -n "$OPEN" ]; then
    if [ -n "$WAS" ] && [ "$WAS" != "$REL" ]; then
      way_back_ok "$WAS" $S/entry.json.next-$REL || { log "not opened: $WAS wrote its state, and does not say that $REL can take it"; exit 5; }
      # Copied too, as it is before any change of release.
      copy_core || { log "not opened; nothing written"; exit 1; }
    fi
    systemctl --user reset-failed daimon-$N daimon-$N-relay 2>/dev/null  # one that systemd gave up on starts again
    log "open with $REL"
    # entry.json last: until all is written, it says what wrote the state.
    { mkdir -p $U && put $S/$MCP.next-$REL $S/$MCP && put $S/daimon-$N.service.next-$REL $U/daimon-$N.service &&
      put $S/daimon-$N-relay.service.next-$REL $U/daimon-$N-relay.service && chmod 0644 $U/daimon-$N.service $U/daimon-$N-relay.service &&
      put $S/entry.json.next-$REL $S/entry.json; } || {
      log "not opened: a file could not be written"; rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload; exit 1; }
  else
    # A second install of REL (another list or setting): what it replaces is REL's own, and is only for a start that fails.
    BACK=before-$REL; grep -qF "$R/$REL/bin/" $S/entry.json && BACK=again-$REL
    copy_core && save_files $BACK || { log "NOT installed: it goes on as it was"; go_on; exit 1; }
    log "install $REL, paths -> $TARGET (goal=$goal)"
    { put $S/entry.json.next-$REL $S/entry.json && put $S/$MCP.next-$REL $S/$MCP && chmod 0600 $S/entry.json $S/$MCP &&
      sed -i -E "s#[^ =]+/bin/daimon-entry#$R/$TARGET/bin/daimon-entry#" $U/daimon-$N.service &&
      sed -i -E "s#[^ =]+/scripts/telegram_relay\.py#$R/$TARGET/scripts/telegram_relay.py#" $U/daimon-$N-relay.service &&
      grep -qF "$R/$TARGET/bin/daimon-entry" $U/daimon-$N.service && [ "$(relay_release)" = "$(basename "$(readlink -f $R/$TARGET)")" ]; } || {
      log "NOT installed: a file could not be written; it goes on as it was"; back_files $BACK; systemctl --user daemon-reload; go_on; exit 1; }
  fi
fi
systemctl --user daemon-reload
[ "$goal" = active ] && log "goal: $("${DAIMON_RESTORE_GOAL:-$HOME/.local/state/daimon-rewrite/switch/restore-goal.py}" $S/core/core.sqlite $CONV 2>&1)"
st=unknown
if start_relay "$(relay_release)"; then systemctl --user start daimon-$N; tries=${OPEN:+60}; tries=${tries:-30}; else st=relay-not-started tries=0; fi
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
  [ "$BACK" = again-$REL ] || way_back_ok || {   # the same release takes over what it wrote
    log "NOT restored: $REL is started again as it was; it needs a look now. Settle what is above, then --rollback, or WAY_BACK_ACCEPTED=\"reason\""
    start_relay $REL; systemctl --user start daimon-$N; exit 1; }
  cp -a $S/entry.json $S/entry.json.failed-$REL
  back_files $BACK || { log "NOT restored: a file could not be written; it is stopped and needs a look now"; exit 1; }
  systemctl --user daemon-reload
  go_on
  st=unknown; for i in $(seq 1 30); do sleep 3; st=$(state); [ "$st" = open ] && break; done
  [ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
  log "restored: session=$st health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 200)"
  exit 1
fi
[ "$st" = open ] || exit 1
join_backups
