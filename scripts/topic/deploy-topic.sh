#!/bin/bash
# deploy-topic.sh --open N    start Topic N, which does not run: a new one, or one that --close stopped. Installs its staged files (every NAME.next:
#                             its configuration, its list of servers and its two units) and starts it on the release that `current` names (start-topic).
#                             If it does not come back open, it is stopped and its units are removed; its state stays. If it took work meanwhile
#                             that would be cut, it is left as it is (exit 3). open_topic.py stages it, and calls this. One whose entry runs already
#                             (an opening that was cut) is only checked
# deploy-topic.sh --close N   stop Topic N and keep it from starting with the host, if it is idle now (exit 3 if not). Its state and units stay
# deploy-topic.sh --halt N    stop Topic N, whatever became of its opening, unless something is in its hands that would be cut (exit 3): for who takes it
#                             back. What waits in its queue does not hold it, nor what cannot be asked to one that does not serve
# A Topic that runs changes its release by itself: daimon-release use.
# One act at a time on a Topic: each of these holds its lock (STATE/switch.lock) from its first check to its end. Exit 4: another act has it.
# --close never cuts a turn or native work: it wants two idle readings 3 s apart with no unfinished turn, no unpublished delivery, no background
# work the harness reported, no process under the native harness other than its MCP servers and helpers, and no native turn or subagent without its
# final message (topic-unfinished.py beside this script, whose only use is this one; DAIMON_TOPIC_UNFINISHED names another). What cannot be read counts as busy.
# An entry is stopped in one way only, by all of these. The last look is at one that cannot begin anything: its cgroup is frozen, and it is ended
# without running again if it still has nothing in hand, by its store, its processes and the transcripts; otherwise it is thawed and goes on, with nothing
# of it stopped. One between two starts is not down, and is never stopped blind, as the next one may have taken work: its next start is held (a condition
# in the runtime directory, which touches none that runs), and then it is down, or it runs and is looked at. That is done by a unit of its own
# (closing-daimon-N), which thaws and takes the condition away whatever happens to that unit or to who asked. The entry has no work of its own at a TERM:
# it ends at once, and its adapter ends when it sees that. The relay is stopped after it is confirmed down (releases.py state): until then a send may need it.
# Nothing else is killed. The unit is KillMode=process: detached work (tmux, nohup, setsid) in its cgroup goes on.
# BUSY_ONLY=1 with --close prints what the gate sees now and exits; it changes nothing.
# A session counts as open only when its adapter stays up, and a release that is new here only when it says that it opened (start-topic).
set -u
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
HERE=$(dirname "$(readlink -f "$0")")
R=${DAIMON_CORE_RELEASES:-$(dirname "$(dirname "$(dirname "$HERE")")")}
U=$HOME/.config/systemd/user
LOG=$R/deploy-log.txt
OPEN= CLOSE=
case "${1:-}" in --open) OPEN=1;; --close) CLOSE=1;; --halt|--frozen|--thaw) ;; *) sed -n '2,/^set -u/p' "$0" | grep '^#'; exit 2;; esac
N=$2
S=$HOME/.local/state/daimon-$N
main_pid() { systemctl --user show -p MainPID --value daimon-$N; }
log() { echo "$(date -u +%FT%TZ) $N: $*" | tee -a $LOG; }
. "$HERE/topic-switch.sh"
is() { python3 -I "$HERE/releases.py" state "$1" || echo between; }  # up, down or between
CLOSING=closing-daimon-$N
HELD=$XDG_RUNTIME_DIR/systemd/user/daimon-$N.service.d
# By its file and not by `systemctl freeze`: systemd never starts nor stops again a unit that ended by itself while it knew it frozen.
frozen_as() { # 0 or 1
  local g f; g=$(systemctl --user show -p ControlGroup --value daimon-$N); f=/sys/fs/cgroup$g
  [ -n "$g" ] && [ -e "$f/cgroup.freeze" ] && echo $1 >"$f/cgroup.freeze" || return 1
  for _ in {1..200}; do grep -qx "frozen $1" "$f/cgroup.events" 2>/dev/null && return 0; sleep 0.05; done; return 1
} 2>/dev/null
hold() { [ -e "$HELD/closing.conf" ] || { mkdir -p "$HELD" && printf '[Service]\nExecCondition=/bin/false\n' >"$HELD/closing.conf" && systemctl --user daemon-reload; }; }
let_go() {
  frozen_as 0
  [ ! -e "$HELD/closing.conf" ] || { rm -f "$HELD/closing.conf"; rmdir "$HELD" 2>/dev/null; systemctl --user daemon-reload; }
}
[ "$1" = --thaw ] && { let_go; exit 0; }
[ -d "$S" ] || { echo "missing $S; nothing changed"; exit 2; }
[ "${BUSY_ONLY:-}" = 1 ] || [ "$1" = --frozen ] || lock_topic "$([ -n "$OPEN" ] && echo 0 || echo "${DAIMON_LOCK_SECONDS:-60}")" || { log "another act on this Topic goes on; nothing changed"; exit 4; }
if [ "${BUSY_ONLY:-}" != 1 ] && [ "$1" != --frozen ]; then  # one that was asked before, by who did not live to see it, comes to its end first
  until=$((SECONDS + 180))
  until [ "$(is $CLOSING)" = down ]; do [ $SECONDS -lt $until ] || { log "another stop of it does not end; nothing changed"; exit 4; }; sleep 1; done
  let_go
fi
RUNS=; [ -n "$OPEN" ] && [ "$(is daimon-$N)" != down ] && RUNS=1
CONF=$S/entry.json; [ -n "$OPEN" ] && [ -z "$RUNS" ] && CONF=$S/entry.json.next
[ "$1" = --halt ] && [ ! -f "$CONF" ] && [ "$(is daimon-$N)" = down ] && CONF=  # an opening that was cut before it had one
[ -z "$CONF" ] || [ -f "$CONF" ] || { echo "missing $CONF; nothing changed"; exit 2; }
P= CONV=
[ -z "$CONF" ] || {
P=$(python3 -I -c "import json;print(json.load(open('$CONF'))['status'].split(':')[1])")
CONV=$(python3 -I -c "import json;print(json.load(open('$CONF'))['conversation']['id'])")
}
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
  who=$(session) || { echo 99; return; }
  n=$(python3 -I "${DAIMON_TOPIC_UNFINISHED:-$HERE/topic-unfinished.py}" $who "$(main_pid)" ${VERBOSE:+-v})
  echo "${n:-99}"
}
session() { python3 -I "$HERE/owed.py" $S/core/core.sqlite session "$CONV" 2>/dev/null; }
down() { [ "$(is daimon-$N)" = down ] && [ "$(is daimon-$N-relay)" = down ]; }
# Work under the native harness that is not its MCP servers or helpers: a shell command or a background terminal.
native_busy() { # PID: below it; without one, below the entry
  local main n=0 p all
  main=${1:-$(main_pid)}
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
# What it has not finished: a turn, a message the harness did not take, an answer not published.
owed() { python3 -I "$HERE/owed.py" $S/core/core.sqlite "$@" 2>/dev/null || echo 99; }
# What a stop would cut now, by its store and its processes alone: a frozen entry answers this too, and one that does not serve. Turns and native work are
# only where an adapter runs, and native work where that one has a harness.
in_hand() {
  local a n=0 what=sending main
  main=$(main_pid); [ "${main:-0}" -gt 0 ] || { echo 99; return; }
  for a in $(pgrep -P "$main" -f '(^|/)daimon-[a-z-]+-adapter( |$)'); do
    what=in-hand
    pgrep -P "$a" >/dev/null || continue
    n=$((n + $(native_busy "$a")))
    [[ "$(session)" = *" None" ]] || n=$((n + $(unfinished)))
  done
  echo $((n + $(owed $what)))
}
# And nothing waits in its queue.
at_rest() { echo $(($(in_hand) + $(owed))); }
if [ "$1" = --frozen ]; then
  for ((until = SECONDS + 60; SECONDS < until;)); do
    case "$(is daimon-$N)" in
      down) exit 0;;
      up)
        frozen_as 1 || { frozen_as 0; sleep 0.1; continue; }  # it ended meanwhile
        main=$(main_pid); [ "${main:-0}" -gt 0 ] || { frozen_as 0; continue; }
        # One that would do something at a TERM is not ended by it while it is frozen.
        (( 0x$(sed -n 's/^SigCgt:[[:space:]]*//p' /proc/$main/status) & 0x4000 )) && exit 1
        [ "$($3)" = 0 ] || exit 3
        systemctl --user kill --kill-whom=main --signal=TERM daimon-$N
        for _ in {1..50}; do [ "$(main_pid)" = "$main" ] || break; sleep 0.1; done
        [ "$(main_pid)" != "$main" ] || exit 1
        frozen_as 0;;
      *) hold; sleep 0.1;;
    esac
  done
  exit 1
fi
# quiet_stop LOOK TIMES: both units down, with nothing cut. 3: LOOK (at_rest, in_hand) always found something. 1: it could not be done, or not in its time.
# (No SuccessExitStatus for that 3: systemd-run would say 0.)
quiet_stop() {
  local i code=3
  for ((i = 0; i < $2; i++)); do
    [ $i = 0 ] || sleep 3
    case "$(is daimon-$N)" in down) code=0; break;; up) code=3; [ "$($1)" = 0 ] || continue;; esac
    systemd-run --user --wait --collect --quiet --unit=$CLOSING -p RuntimeMaxSec=120 -p "ExecStopPost=/bin/bash $HERE/deploy-topic.sh --thaw $N" \
      --setenv=HOME="$HOME" --setenv=PATH="$PATH" --setenv=XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" --setenv=DAIMON_CORE_RELEASES="$R" \
      ${DAIMON_TOPIC_UNFINISHED:+--setenv=DAIMON_TOPIC_UNFINISHED="$DAIMON_TOPIC_UNFINISHED"} /bin/bash "$HERE/deploy-topic.sh" --frozen $N $1; code=$?
    let_go
    [ $code = 3 ] || break
  done
  [ $code = 0 ] || return $code
  [ "$(is daimon-$N)" = down ] || return 1
  systemctl --user stop daimon-$N-relay 2>/dev/null  # an opening that failed took its unit away
  down
}
if [ -n "$CLOSE" ]; then
  # What it keeps unsent (after a Stop, say) is no work of now, but it is not stopped with it: it would be started again at once, each time.
  [ "$(owed)" = 0 ] || { log "not closed: it has something that it did not finish"; exit 3; }
  { [ "$(busy)" = 0 ] && sleep 3 && [ "$(busy)" = 0 ]; } || { log "not closed: it is not idle"; exit 3; }
  quiet_stop at_rest 1; code=$?
  [ $code = 3 ] && { log "not closed: something came meanwhile, and goes on"; exit 3; }
  [ $code = 0 ] || { log "not closed: the entry could not be stopped"; go_on; exit 1; }
  # One that ended by itself meanwhile may have left something.
  [ "$(owed)" = 0 ] || { log "not closed: it ended by itself with something that it did not finish"; go_on; exit 3; }
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  log "closed: its state and units stay"; exit 0
fi
if [ -z "$OPEN" ]; then
  quiet_stop in_hand 10; code=$?
  case $code in 0) log "stopped, with nothing in hand";; 3) log "not stopped: it has work in hand";; *) log "the entry or its relay did not stop";; esac
  exit $code
fi
if [ -n "$RUNS" ]; then
  log "it runs already: only checked"
else
  # Nothing is written under a running entry.
  quiet_stop in_hand 1 || { log "the entry did not stop; nothing written"; exit 1; }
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
  [ "$(is daimon-$N)" = down ] && break  # nobody starts it again
  [ $SECONDS -ge $until ] && [ "$st" != open ] && ! grep -q '"trying"' "$S/release.json" 2>/dev/null && break
  [ $SECONDS -ge $((until + 1000)) ] && break
done
[ "$st" = open ] && ! settled && st=did-not-stay-open
[ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
log "$(systemctl --user is-active daimon-$N daimon-$N-relay | tr '\n' ' ') session=$st exe=$(readlink /proc/$(systemctl --user show -p MainPID --value daimon-$N)/exe) health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 300)"
if [ "$st" = open ]; then systemctl --user enable daimon-$N-relay daimon-$N 2>/dev/null; fi
if [ "$st" != open ]; then
  quiet_stop in_hand 10; code=$?
  [ $code = 0 ] || { log "FAIL: session=$st; not open, and left as it is: $([ $code = 3 ] && echo "it has work in hand" || echo "it did not stop")"; exit $code; }
  log "FAIL: session=$st; not open: stopped, and its units removed"
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload
  exit 1
fi
