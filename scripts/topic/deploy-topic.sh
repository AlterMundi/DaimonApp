#!/bin/bash
# deploy-topic.sh --open N    start Topic N, which does not run: a new one, or one that --close stopped. Installs its staged files (every NAME.next:
#                             its configuration, its list of servers and its two units) and starts it on the release that `current` names (start-topic).
#                             If it does not come back open, it is stopped and its units are removed; its state stays. open_topic.py stages it, and
#                             calls this. One whose entry runs already (an opening that was cut) is only checked
# deploy-topic.sh --close N   stop Topic N and keep it from starting with the host, if it is idle now (exit 3 if not). Its state and units stay
# A Topic that runs changes its release by itself: daimon-release use.
# One act at a time on a Topic: each of these holds its lock (STATE/switch.lock) from its first check to its end. Exit 4: another act has it.
# --close never cuts a turn or native work: it wants two idle readings 3 s apart with no unfinished turn, no unpublished delivery, no background
# work the harness reported, no process under the native harness other than its MCP servers and helpers, and no native turn or subagent without its
# final message (topic-unfinished.py beside this script, whose only use is this one; DAIMON_TOPIC_UNFINISHED names another). What cannot be read counts as busy.
# Nothing is killed. The unit is KillMode=process: detached work (tmux, nohup, setsid) in its cgroup goes on.
# BUSY_ONLY=1 with --close prints what the gate sees now and exits; it changes nothing.
# A session counts as open only when its adapter stays up, and a release that is new here only when it says that it opened (start-topic).
set -u
export XDG_RUNTIME_DIR=/run/user/$(id -u)
HERE=$(dirname "$(readlink -f "$0")")
R=${DAIMON_CORE_RELEASES:-$(dirname "$(dirname "$(dirname "$HERE")")")}
U=$HOME/.config/systemd/user
LOG=$R/deploy-log.txt
OPEN= CLOSE=
case "${1:-}" in --open) OPEN=1;; --close) CLOSE=1;; *) sed -n '2,/^set -u/p' "$0" | grep '^#'; exit 2;; esac
N=$2
S=$HOME/.local/state/daimon-$N
main_pid() { systemctl --user show -p MainPID --value daimon-$N; }
log() { echo "$(date -u +%FT%TZ) $N: $*" | tee -a $LOG; }
. "$HERE/topic-switch.sh"
[ -d "$S" ] || { echo "missing $S; nothing changed"; exit 2; }
[ "${BUSY_ONLY:-}" = 1 ] || lock_topic "$([ -n "$OPEN" ] && echo 0 || echo "${DAIMON_LOCK_SECONDS:-60}")" || { log "another act on this Topic goes on; nothing changed"; exit 4; }
RUNS=; [ -n "$OPEN" ] && [ "$(main_pid)" -gt 0 ] 2>/dev/null && RUNS=1
CONF=$S/entry.json; [ -n "$OPEN" ] && [ -z "$RUNS" ] && CONF=$S/entry.json.next
[ -f "$CONF" ] || { echo "missing $CONF; nothing changed"; exit 2; }
P=$(python3 -I -c "import json;print(json.load(open('$CONF'))['status'].split(':')[1])")
CONV=$(python3 -I -c "import json;print(json.load(open('$CONF'))['conversation']['id'])")
obs() { curl -s --max-time 5 http://127.0.0.1:$P/v1/observe; }
turns_busy() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(sum(1 for t in d['turns'] if t.get('state')!='finished')+sum(1 for x in d['deliveries'] if x['state'].get('state') not in ('published','uncertain','resolved')))" 2>/dev/null || echo 99; }
# Processes the entry tracks (/v1/health processes), except the harness itself (codex app-server, the Claude
# bridge supervisor, the relay of Antigravity), which stays up while the Topic is idle. An unreadable record counts as busy.
procs_busy() { curl -s --max-time 5 http://127.0.0.1:$P/v1/health | python3 -I -c "
import json,sys
n=0
for p in json.load(sys.stdin)['processes'] or []:
    try: c=open('/proc/%d/cmdline'%p['pid']).read().replace('\0',' ')
    except FileNotFoundError: continue
    except Exception: n+=1; continue
    n+=not (' app-server' in c or 'agent-sdk-bridge.mjs' in c or 'daimon-agy-sdk-adapter --relay ' in c)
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
      *daimon-entry*|*daimon-*-adapter*|*/bin/localharness\ |*app-server*|*codex-code-mode-host*|*mcp*|*dmk_*|*daimon_drive*|*curate*|*/node\ *agent-sdk*|*sccache*|"") ;;
      *) n=$((n+1));;
    esac
  done
  echo $n
}
busy() { echo $(( $(turns_busy) + $(procs_busy) + $(native_busy) + $(unfinished) )); }
state() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(next((c.get('session_state') for c in d['conversations'] if c['id']=='$CONV'),'missing'))" 2>/dev/null || echo unreachable; }
[ "${BUSY_ONLY:-}" = 1 ] && { echo "turns+deliveries=$(turns_busy) processes=$(procs_busy) native=$(native_busy) unfinished=$(unfinished)"; exit 0; }
need=
[ -n "$OPEN" ] && [ -z "$RUNS" ] && need="$S/entry.json.next $S/daimon-$N.service.next $S/daimon-$N-relay.service.next"
for f in $need; do [ -f $f ] || { log "missing $f; nothing changed"; exit 2; }; done
go_on() { systemctl --user start daimon-$N-relay daimon-$N; }
# One file is replaced whole or not at all.
put() { cp -a "$1" "$2.new" && mv -f "$2.new" "$2"; }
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
if [ -n "$RUNS" ]; then
  log "it runs already: only checked"
else
  systemctl --user stop daimon-$N daimon-$N-relay
  # Nothing is written under a running entry.
  stopped || { log "the entry did not stop; nothing written"; exit 1; }
  systemctl --user reset-failed daimon-$N daimon-$N-relay 2>/dev/null  # one that systemd gave up on starts again
  log "open with $(basename "$(readlink -f "$R/current")")"
  installed=1; mkdir -p $U
  for f in $S/*.next; do
    n=$(basename "$f" .next); case $n in *.service) put "$f" "$U/$n" && chmod 0644 "$U/$n";; *) put "$f" "$S/$n";; esac || installed=
  done
  [ -n "$installed" ] || {
    log "not opened: a file could not be written"; rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload; exit 1; }
fi
systemctl --user daemon-reload
st=unknown
systemctl --user start daimon-$N; until=$((SECONDS + 90))  # its relay is started first by start-topic
# A release that opens here for the first time says so once it stayed open; one that is tried again, or back to the last one, is waited for.
settled() { python3 -I -c "import json,sys;r=json.load(open('$S/release.json'));sys.exit(not r.get('opened') or 'trying' in r)" 2>/dev/null; }
while :; do
  sleep 3; st=$(state)
  [ "$st" = open ] && settled && break
  case "$(systemctl --user show -p ActiveState --value daimon-$N)" in inactive|failed) break;; esac # nobody starts it again
  [ $SECONDS -ge $until ] && [ "$st" != open ] && ! grep -q '"trying"' "$S/release.json" 2>/dev/null && break
  [ $SECONDS -ge $((until + 1000)) ] && break
done
[ "$st" = open ] && ! settled && st=did-not-stay-open
[ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
log "$(systemctl --user is-active daimon-$N daimon-$N-relay | tr '\n' ' ') session=$st exe=$(readlink /proc/$(systemctl --user show -p MainPID --value daimon-$N)/exe) health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 300)"
if [ "$st" = open ]; then systemctl --user enable daimon-$N-relay daimon-$N 2>/dev/null; fi
if [ "$st" != open ]; then
  log "FAIL: session=$st; not open: stopped, and its units removed"
  systemctl --user stop daimon-$N daimon-$N-relay
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload
  stopped || log "the entry did not stop"
  exit 1
fi
