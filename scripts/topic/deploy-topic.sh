#!/bin/bash
# deploy-topic.sh --open N    start Topic N, which does not run: a new one, or one that --close stopped. Installs its staged files (every NAME.next:
#                             its configuration, its list of servers and its two units) and starts it on the release that `current` names (start-topic).
#                             If it does not come back open, it is stopped and its units are removed; its state stays. If it took work meanwhile
#                             that would be cut, it is left as it is (exit 3). open_topic.py stages it, and calls this. One whose entry runs already
#                             (an opening that was cut) is only checked
# deploy-topic.sh --close N   stop Topic N and keep it from starting with the host, if it is idle now (exit 3 if not). Its state and units stay
# deploy-topic.sh --halt N    stop Topic N, whatever became of its opening, unless something is in its hands that would be cut (exit 3): for who takes it
#                             back. What waits in its queue does not hold it, nor what cannot be asked to one that does not serve
# deploy-topic.sh --again N   settle what a stop that did not end well still owes (STATE/stopping), and nothing else. By open_topic.py
# Exit 5, of any of them: it is not known how it is. What stops it goes on, or left something that could not be taken away, or it was not seen to run again.
# The next act on it finds out, and the next tick of open_topic.py is one (--again), so it does not stay down in silence.
# A Topic that runs changes its release by itself: daimon-release use.
# One act at a time on a Topic: each of these holds its lock (STATE/switch.lock) from its first check to its end. Exit 4: another act has it.
# --close never cuts a turn or native work: it wants two idle readings 3 s apart with no unfinished turn, no unpublished delivery, no background
# work the harness reported, no process under the native harness other than its MCP servers and helpers, and no native turn or subagent without its
# final message (topic-unfinished.py beside this script, whose only use is this one; DAIMON_TOPIC_UNFINISHED names another). What cannot be read counts as busy.
# An entry is stopped in one way only, by all of these. The last look is at one that cannot begin anything: every process of its cgroup is stopped (SIGSTOP),
# and every one of the cgroup of the commands of its model (work-scope), and it is ended without running again if it still has nothing in hand, by its store, its processes and the transcripts; otherwise they all go on. The
# processes and never the cgroup: systemd starts whatever it starts of a unit inside it and waits for that, so a frozen one hangs the manager of all.
# One between two starts is not down, and is never stopped blind, as the next one may have taken work: its next start is held (a condition in the runtime
# directory, which touches none that runs), and then it is down, or it runs and is looked at. That is done by a unit of its own (closing-daimon-N). What is
# stopped and held has one owner, that unit while it exists, which lets it go in its ExecStopPost, whatever happens to it or to who asked. Nobody else
# does, nor starts the entry, before that unit is seen down. The entry has no work of its own at a TERM: it ends at once, and its adapter, which goes on only
# then, ends when it sees that. The relay is stopped after it is confirmed down (releases.py state): until then a send may need it.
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
case "${1:-}" in --open) OPEN=1;; --close) CLOSE=1;; --halt|--again|--stopped|--let-go) ;; *) sed -n '2,/^set -u/p' "$0" | grep '^#'; exit 2;; esac
N=$2
S=$HOME/.local/state/daimon-$N
main_pid() { systemctl --user show -p MainPID --value daimon-$N; }
log() { echo "$(date -u +%FT%TZ) $N: $*" | tee -a $LOG; }
. "$HERE/topic-switch.sh"
is() { python3 -I "$HERE/releases.py" state "$1" || echo between; }  # up, down or between
CLOSING=closing-daimon-$N
HELD=$XDG_RUNTIME_DIR/systemd/user/daimon-$N.service.d
# STATE/stopping: what an act still owes, there from its first moment until that is settled. A line `PID START` for each process that it stopped, written before
# it does: these and no others are let go, whoever is in the cgroup by then. One `restart`, if it is to run again should the act not come to its end: from
# before anything that can keep it down. That goes only when it `runs`.
OWED=$S/stopping
owe() { printf '%s\n' "$@" >"$OWED.new" && mv -f "$OWED.new" "$OWED"; }  # LINE...: this and no more. An empty one is nothing
nothing_owed() { rm -f "$OWED"; [ ! -e "$OWED" ]; }
proc() { local s; s=$(<"/proc/$1/stat") && s=${s##*) } && set -- $s && echo "$1 ${20}"; } 2>/dev/null  # its state and its start
ours() { [[ "$(proc ${1% *})" = *" ${1#* }" ]]; }  # LINE: that process, and not another with its number
# Children first: none sees another one of them stopped. One that could not be let go stays owed. 1: some did.
all_go_on() {
  local i l lines left=() code=0
  [ -e "$OWED" ] || return 0
  mapfile -t lines <"$OWED" || return 1
  for ((i = ${#lines[@]} - 1; i >= 0; i--)); do
    l=${lines[i]}
    case $l in '') ;; restart) left+=("$l");; *) ! ours "$l" || kill -CONT ${l% *} || ! ours "$l" || { left+=("$l"); code=1; };; esac
  done
  owe '' "${left[@]}" && return $code
} 2>/dev/null
# PID CGROUP COMMANDS: that one first, then all of its cgroup and of the scopes of its commands (COMMANDS*.scope, there only while one runs).
# Until two passes in a row find the same processes, all of them stopped: one that was not may have started another. 1: not in 20
# passes, as one of another user or one that waits for a disk. One that was stopped already is not of this act.
all_stopped() {
  local i p now left list= seen
  for i in {1..20}; do
    seen=$list left=; list=$(find "$2/cgroup.procs" "$3"*.scope -name cgroup.procs -exec cat {} + | sort -nu)
    for p in $1 $list; do
      now=$(proc $p) || continue
      case "$now" in [TtXZ]*) ;; *) left=1; echo "$p ${now#* }" >>"$OWED" && kill -STOP $p;; esac
    done
    [ -n "$list" ] && [ -z "$left" ] && [ "$list" = "$seen" ] && return 0
    [ -z "$left" ] || sleep 0.05
  done
  return 1
} 2>/dev/null
hold() { [ -e "$HELD/closing.conf" ] || { mkdir -p "$HELD" && printf '[Service]\nExecCondition=/bin/false\n' >"$HELD/closing.conf" && systemctl --user daemon-reload; }; }
# By its file or by what systemd has loaded. One that does not say is held.
held() { local d; [ -e "$HELD/closing.conf" ] || ! d=$(systemctl --user show -p DropInPaths --value daimon-$N) || [[ "$d" = *closing.conf* ]]; }
both_up() { [ "$(is daimon-$N) $(is daimon-$N-relay)" = "up up" ]; }
# PID: it was told to end and has not yet: the signal waits for it (TERM, or the KILL that the kernel makes of it), or it is on its way out.
ending() {
  local k v s
  while read -r k v; do case $k in SigPnd:|ShdPnd:) (( 0x$v & 0x4100 )) && return 0;; esac; done <"/proc/$1/status" || return 0
  s=$(<"/proc/$1/stat") && set -- ${s##*) } && ! (( $7 & 4 )) || return 0
  return 1
} 2>/dev/null
# Both are up and stay so: nothing holds the next start, and its entry, the same one twice, was not told to end. The one word on that a start is not owed any more.
runs() {
  local i main was=
  for i in 1 2; do
    both_up && ! held && main=$(main_pid) && [ "${main:-0}" -gt 0 ] && [ "${was:-$main}" = "$main" ] && ! ending $main || return 1
    was=$main; [ $i = 2 ] || sleep 0.5
  done
}
# 1: something is left, and STATE/stopping with it. 0 with it there: it is to be started.
let_go() {
  local start
  all_go_on || return 1
  ! held || { rm -f "$HELD/closing.conf"; rmdir "$HELD" 2>/dev/null; systemctl --user daemon-reload; ! held || return 1; }
  [ -e "$OWED" ] || return 0
  start=$(<"$OWED") || return 1
  [[ "$start" != *restart* ]] || runs || return 0
  nothing_owed
}
[ "$1" = --let-go ] && { let_go; exit; }
[ -d "$S" ] || { echo "missing $S; nothing changed"; exit 2; }
[ "${BUSY_ONLY:-}" = 1 ] || [ "$1" = --stopped ] || lock_topic "$([ -n "$OPEN" ] && echo 0 || echo "${DAIMON_LOCK_SECONDS:-60}")" || { log "another act on this Topic goes on; nothing changed"; exit 4; }
# What closes it has ended. It takes 180 s at most (quiet_stop); past the bound it is left alone.
closer_down() { local until=$((SECONDS + 200)); until [ "$(is $CLOSING)" = down ]; do [ $SECONDS -lt $until ] || return 1; sleep 1; done; }
if [ "${BUSY_ONLY:-}" != 1 ] && [ "$1" != --stopped ]; then
  # Recovery, and no part of a stop: of one that was asked before, whose ExecStopPost failed. With the lock of the Topic, and what closed it down.
  closer_down || { log "not known whether it stopped: a stop of before does not end; nothing changed"; exit 5; }
  let_go || { log "what a stop of before left (its next start held, or some process of it stopped) could not be taken away; nothing else changed"; exit 5; }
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
# The commands of its model that go on in a group of their own with nothing that runs now to answer for them, one a line, each with its PID, its group and
# how a person ends it. They are work in hand, whatever became of the worker that began them, and are never ended here.
# Only the entry of this release reads it, and what is no whole answer of it is an error.
left() { python3 -I "$HERE/releases.py" left daimon-$N 2>/dev/null; }
tell_left() { local l said; said=$(left) || said="what goes on in the groups of its commands cannot be read"; while read -r l; do [ -z "$l" ] || log "$l"; done <<<"$said"; }
left_behind() { local said; said=$(left) || { echo 99; return; }; [ -z "$said" ] || said+=$'\n'; said=${said//[^$'\n']}; echo ${#said}; }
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
busy() { echo $(( $(turns_busy) + $(procs_busy) + $(native_busy) + $(unfinished) + $(left_behind) )); }
state() { obs | python3 -c "import json,sys;d=json.load(sys.stdin);print(next((c.get('session_state') for c in d['conversations'] if c['id']=='$CONV'),'missing'))" 2>/dev/null || echo unreachable; }
[ "${BUSY_ONLY:-}" = 1 ] && { echo "turns+deliveries=$(turns_busy) processes=$(procs_busy) native=$(native_busy) left=$(left_behind) unfinished=$(unfinished)"; exit 0; }
need=
[ -n "$OPEN" ] && [ -z "$RUNS" ] && need="$S/entry.json.next $S/daimon-$N.service.next $S/daimon-$N-relay.service.next"
for f in $need; do [ -f $f ] || { log "missing $f; nothing changed"; exit 2; }; done
unknown() { log "not known how it is: $*. The next act on it, or the next tick of open_topic.py, goes on with it"; exit 5; }
# enabled|disabled: whether none of the two is the other thing (one with no [Install] is neither).
both_are() { local said; said=$(systemctl --user is-enabled daimon-$N daimon-$N-relay 2>/dev/null); [ "$(wc -w <<<"$said")" = 2 ] && [[ "$said" != *$([ $1 = enabled ] && echo disabled || echo enabled)* ]]; }
# Only with what closes it down: after the recovery above, or after quiet_stop. One that was told to end and did not yet is not started: that is still owed.
go_on() {
  owe restart && systemctl --user enable daimon-$N-relay daimon-$N 2>/dev/null; both_are enabled || unknown "it could not be made to start with the host"
  systemctl --user start daimon-$N-relay daimon-$N
  for _ in {1..10}; do
    runs && nothing_owed && { log "it goes on"; return 0; }
    sleep 0.5
  done
  unknown "it was not seen to run again"
}
if [ "$1" = --again ]; then
  [ ! -e "$OWED" ] || go_on
  exit 0
fi
# One file is replaced whole or not at all.
put() { cp -a "$1" "$2.new" && mv -f "$2.new" "$2"; }
# What it has not finished: a turn, a message the harness did not take, an answer not published.
owed() { python3 -I "$HERE/owed.py" $S/core/core.sqlite "$@" 2>/dev/null || echo 99; }
# What a stop would cut now, by its store and its processes alone: a stopped entry answers this too, and one that does not serve. Turns and native work are
# only where an adapter runs, and native work where that one has a harness.
in_hand() {
  local a n=0 what=sending main
  main=$(main_pid); [ "${main:-0}" -gt 0 ] || { echo 99; return; }
  local kids; kids=$(pgrep -P "$main" -f '(^|/)daimon-[a-z-]+-adapter( |$)'); [ $? -le 1 ] || { echo 99; return; }
  for a in $kids; do
    what=in-hand
    pgrep -P "$a" >/dev/null; case $? in 0) ;; 1) continue;; *) echo 99; return;; esac
    n=$((n + $(native_busy "$a")))
    [[ "$(session)" = *" None" ]] || n=$((n + $(unfinished)))
  done
  echo $((n + $(owed $what) + $(left_behind)))
}
# And nothing waits in its queue.
at_rest() { echo $(($(in_hand) + $(owed))); }
if [ "$1" = --stopped ]; then  # N LOOK, and `restart` if it is to run again should this not come to its end. Not for an opening: one that keeps ending is
  # of the opener, which tries it again and tells, and would never come to that if it was started for this at each tick. What it took down is owed after it.
  [ -z "${4:-}" ] || owe restart || exit 1
  case "$(systemctl --user show -p Restart --value daimon-$N)" in always|on-success) hold;; esac  # or its TERM would start it again
  manager=$(systemctl --user show -p ControlGroup --value)
  [ -n "$manager" ] || exit 1
  for ((until = SECONDS + 60; SECONDS < until;)); do
    case "$(is daimon-$N)" in
      down) exit 0;;
      up)
        main=$(main_pid) group=$(systemctl --user show -p ControlGroup --value daimon-$N)
        [ "${main:-0}" -gt 0 ] && [ -n "$group" ] || { sleep 0.1; continue; }
        all_stopped $main "/sys/fs/cgroup$group" "/sys/fs/cgroup$manager/work.slice/run-daimon-$N." || exit 3
        # It may have ended by itself meanwhile, and another one begun.
        [ "$(is daimon-$N) $(main_pid)" = "up $main" ] || { all_go_on || exit 1; continue; }
        # One that would do something at a TERM would do it.
        caught=$(sed -n 's/^SigCgt:[[:space:]]*//p' /proc/$main/status); [ -n "$caught" ] && ! (( 0x$caught & 0x4000 )) || exit 1
        [ "$($3)" = 0 ] || exit 3
        kill -TERM $main; kill -CONT $main
        for _ in {1..50}; do [[ "$(cat /proc/$main/stat 2>/dev/null)" =~ ^$|\)\ Z ]] && break; sleep 0.1; done
        [[ "$(cat /proc/$main/stat 2>/dev/null)" =~ ^$|\)\ Z ]] || exit 1
        all_go_on || exit 1;;
      *) hold; sleep 0.1;;
    esac
  done
  exit 1
fi
# quiet_stop LOOK TIMES [OPENS]: both units down, with nothing cut. 3: LOOK (at_rest, in_hand) always found something, or it is down and a command of it
# goes on, which is no matter where it is to be opened. With a 3 it is as this found it: one that ran was seen to run again (go_on, which says 5 if not),
# and only one that was down already is down. 1: it could not be done, and it runs.
# 5: it is not known, as what closes it did not end or left something: nothing is touched, and STATE/stopping
# says what is owed. With 0 it is there too, until who called takes it away at its end.
# (No SuccessExitStatus for that 3: systemd-run would say 0.)
owes_processes() { local l; [ -e "$OWED" ] || return 1; mapfile -t l <"$OWED" && [[ " ${l[*]}" != *" "[0-9]* ]] && return 1; return 0; }
quiet_stop() {
  local i code=3 ran=
  for ((i = 0; i < $2; i++)); do
    [ $i = 0 ] || sleep 3
    case "$(is daimon-$N)" in down) code=0; break;; up) ran=1 code=3; [ "$($1)" = 0 ] || continue;; *) ran=1;; esac
    : >>"$OWED" || return 1
    systemd-run --user --wait --collect --quiet --unit=$CLOSING -p RuntimeMaxSec=120 -p TimeoutStopSec=30 -p "ExecStopPost=/bin/bash $HERE/deploy-topic.sh --let-go $N" \
      --setenv=HOME="$HOME" --setenv=PATH="$PATH" --setenv=XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" --setenv=DAIMON_CORE_RELEASES="$R" \
      ${DAIMON_TOPIC_UNFINISHED:+--setenv=DAIMON_TOPIC_UNFINISHED="$DAIMON_TOPIC_UNFINISHED"} /bin/bash "$HERE/deploy-topic.sh" --stopped $N $1 $([ -n "$OPEN" ] || echo restart); code=$?
    # What it returns may be of the client alone, which can end before the unit does, or never have made it: what is there says.
    closer_down && ! held && ! owes_processes || { [ -z "$OPEN" ] || [ "$(is daimon-$N)" != down ] || echo restart >>"$OWED"; return 5; }
    [ "$(is daimon-$N)" = down ] && { code=0; break; }
    [ $code = 3 ] && continue  # it was told nothing: one that ended by itself meanwhile, and starts, is looked at again
    [ ! -e "$OWED" ] || return 5
    code=1; break
  done
  [ $code != 3 ] || [ ! -e "$OWED" ] || { runs && nothing_owed; } || return 5
  [ $code = 0 ] || return $code
  [ "$(is daimon-$N)" = down ] || return 5
  # Found only now, or not to be read.
  [ -n "${3:-}" ] || [ "$(left_behind)" = 0 ] || { [ -z "$ran" ] || go_on; return 3; }
  systemctl --user stop daimon-$N-relay 2>/dev/null  # an opening that failed took its unit away
  down || return 5
}
# After a 3 of it.
kept() { [ "$(is daimon-$N)" = down ] && echo "it was down already, and a command of it goes on" || echo "not stopped: it has work in hand"; }
if [ -n "$CLOSE" ]; then
  # What it keeps unsent (after a Stop, say) is no work of now, but it is not stopped with it: it would be started again at once, each time.
  [ "$(owed)" = 0 ] || { log "not closed: it has something that it did not finish"; exit 3; }
  { [ "$(busy)" = 0 ] && sleep 3 && [ "$(busy)" = 0 ]; } || { log "not closed: it is not idle"; tell_left; exit 3; }
  quiet_stop at_rest 1; code=$?
  [ $code = 3 ] && { log "not closed: something came meanwhile, and goes on"; tell_left; [ "$(is daimon-$N)" != down ] || go_on; exit 3; }
  [ $code = 5 ] && unknown "what closes it does not end, or left something"
  [ $code = 0 ] || { log "not closed: the entry could not be stopped"; exit 1; }
  # One that ended by itself meanwhile may have left something.
  [ "$(owed)" = 0 ] || { log "not closed: it ended by itself with something that it did not finish"; go_on; exit 3; }
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null; both_are disabled || unknown "it stopped, and would start with the host"
  nothing_owed || unknown "it stopped, and what it owed could not be taken away"
  log "closed: its state and units stay"; exit 0
fi
if [ -z "$OPEN" ]; then
  quiet_stop in_hand 10; code=$?
  case $code in
    0) nothing_owed || unknown "it stopped, and what it owed could not be taken away"; log "stopped, with nothing in hand";;
    3) log "$(kept)"; tell_left;; 5) unknown "what closes it does not end, or left something";; *) log "the entry did not stop";;
  esac
  exit $code
fi
if [ -n "$RUNS" ]; then
  log "it runs already: only checked"
else
  # Nothing is written under a running entry.
  quiet_stop in_hand 1 opens; code=$?
  [ $code = 0 ] || { log "the entry did not stop; nothing written"; [ $code = 5 ] || code=1; exit $code; }
  nothing_owed || unknown "what it owed could not be taken away, and nothing was written"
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
began=$(date +%s); systemctl --user start daimon-$N; until=$((SECONDS + 90))  # its relay is started first by start-topic
# A release that opens here for the first time says so once it stayed open; one that is tried again, or back to the last one, is waited for.
settled() { python3 -I -c "import json,sys;r=json.load(open('$S/release.json'));sys.exit(not r.get('opened') or 'trying' in r)" 2>/dev/null; }
# No release can take it as it is: it only asks again, and whoever opens it says so instead.
nobody() { python3 -I -c "import json,sys;s=json.load(open('$S/release.json')).get('silent',{});sys.exit(not s.get('no') or s['at'] < $began)" 2>/dev/null; }
while :; do
  sleep 3; st=$(state)
  [ "$st" = open ] && settled && break
  [ "$(is daimon-$N)" = down ] && break  # nobody starts it again
  nobody && break
  [ $SECONDS -ge $until ] && [ "$st" != open ] && ! grep -q '"trying"' "$S/release.json" 2>/dev/null && break
  [ $SECONDS -ge $((until + 1000)) ] && break
done
[ "$st" = open ] && ! settled && st=did-not-stay-open
[ "$st" = open ] && { adapter_up || st=adapter-does-not-stay; }
log "$(systemctl --user is-active daimon-$N daimon-$N-relay | tr '\n' ' ') session=$st exe=$(readlink /proc/$(systemctl --user show -p MainPID --value daimon-$N)/exe) health=$(curl -s --max-time 5 http://127.0.0.1:$P/v1/health | head -c 300)"
if [ "$st" = open ]; then
  systemctl --user enable daimon-$N-relay daimon-$N 2>/dev/null; both_are enabled || unknown "it is open, and would not start with the host"
  [ ! -e "$OWED" ] || { runs && nothing_owed; } || unknown "it is open, and a stop of before is not settled"
fi
if [ "$st" != open ]; then
  quiet_stop in_hand 10; code=$?
  [ $code = 0 ] || { log "FAIL: session=$st; not open, and left as it is: $([ $code = 3 ] && kept || { [ $code = 5 ] && echo "it is not known whether it stopped" || echo "it did not stop"; })"; [ $code != 3 ] || tell_left; exit $code; }
  nothing_owed || unknown "session=$st; it stopped, and what it owed could not be taken away"
  systemctl --user disable daimon-$N daimon-$N-relay 2>/dev/null
  rm -f $U/daimon-$N.service $U/daimon-$N-relay.service; systemctl --user daemon-reload
  [ ! -e $U/daimon-$N.service ] && [ ! -e $U/daimon-$N-relay.service ] || unknown "session=$st; it stopped, and its units could not be removed"
  log "FAIL: session=$st; not open: stopped, and its units removed"
  exit 1
fi
