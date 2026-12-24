# topic-switch.sh: sourced by deploy-topic.sh and the switch of Rewrite. The rules of a switch of a Topic (N, S, REL, R, log).
#
# 1. The relay first. An entry adds the texts of a turn to one message by edits. A relay from before that (core-a8237b88) refuses edits and
#    deletions, and the chat then shows each answer twice. So the relay restarts from the package first; the entry starts only once it listens.
# 2. The way back is checked. With the entry stopped, `daimon-entry rollback-check` says whether the earlier entry may take over.
# 3. A session counts as open only when its adapter stays up (adapter_up).
# 4. A switch copies the whole core/, so its copies have a bound (join_backups): after one that ended well.
# 5. One act at a time on a Topic (lock_topic): an upgrade, a way back, an opening and a stop never cross.
# lock_topic SECONDS: waits that long for the Topic's lock, held until this process and what it started end. Whoever calls with it already
# held (open_topic.py) passes its descriptor in DAIMON_TOPIC_LOCK_FD.
lock_topic() {
  local fd=${DAIMON_TOPIC_LOCK_FD:-}
  [ -n "$fd" ] && [ "$(readlink -f /proc/$$/fd/$fd)" = "$(readlink -f "$S/switch.lock")" ] && return 0
  exec 9>>"$S/switch.lock" && flock -w "$1" 9
}
relay_pid() { systemctl --user show -p MainPID --value daimon-$N-relay; }
relay_script() { { tr '\0' '\n' </proc/"$(relay_pid)"/cmdline; } 2>/dev/null | grep -m1 '/telegram_relay\.py$'; }
# start_relay RELEASE: RELEASE is what its script must resolve to (`current` is followed). 20 s.
start_relay() {
  local want=$R/$1/scripts/telegram_relay.py port
  systemctl --user start daimon-$N-relay || return 1
  port=$(systemctl --user cat daimon-$N-relay | grep -o -m1 -- '--listen 127\.0\.0\.1:[0-9]*' | grep -o '[0-9]*$')
  for _ in $(seq 40); do
    [ "$(readlink -f "$(relay_script)" 2>/dev/null)" = "$(readlink -f $want)" ] && ss -Hltnp "sport = :$port" | grep -q "pid=$(relay_pid)," && {
      log "relay of $1 listens on :$port"; return 0; }
    sleep 0.5
  done
  log "the relay of $1 did not listen on :$port"; return 1
}
# adapter_up: the entry's adapter runs, the same process for 6 s. "session=open" alone is what the core has recorded: it says so too when the
# adapter ends at once. It does not prove that the harness answers (Claude starts with the first turn): the acceptance asks a question.
adapter_up() {
  local main a b; main=$(systemctl --user show -p MainPID --value daimon-$N)
  adapter_of() { pgrep -P "$main" -f 'adapter' | sort | tr '\n' ' '; }
  for _ in 1 2 3; do a=$(adapter_of); sleep 6; b=$(adapter_of); [ -n "$a" ] && [ "$a" = "$b" ] && return 0; done
  log "the adapter does not stay up"; return 1
}
# way_back_ok [RELEASE CONF]: only with the entry stopped. Asks RELEASE, which wrote the state (REL), whether what runs with CONF (the
# configuration before REL) may take over. WAY_BACK_ACCEPTED="reason" goes back in spite of a blocker, and is recorded.
way_back_ok() {
  local t ok was=${1:-$REL} conf=${2:-$S/entry.json.before-$REL}
  t=$(mktemp -d "${DAIMON_WAY_BACK_TMP:-/srv/development/debian/build}/way-back.XXXXXX") || return 1
  TMPDIR=$t timeout 300 $R/$was/bin/daimon-entry rollback-check $S/entry.json >$t/checked 2>$t/err
  # What the release brought in its own staged configuration goes with it.
  set -- $t/checked "$conf"; [ -f "$S/entry.json.next-$was" ] && set -- "$@" "$S/entry.json.next-$was"
  python3 -I "$HERE/way-back-ok.py" "$@" >$t/said 2>&1; ok=$?
  while read -r line; do log "way back: $line"; done <$t/said
  rm -rf "${t:?}"
  [ $ok = 0 ] && return 0
  [ -n "${WAY_BACK_ACCEPTED:-}" ] && { log "way back: the blockers above were accepted: $WAY_BACK_ACCEPTED"; return 0; }
  return 1
}
# join_backups: the old backups of the Topic share the workspace files that are the same (dedupe_backups.py). None is deleted: the stores in them
# are kept. It never makes a switch fail, and what it does not finish in its time the next one goes on with.
join_backups() {
  local said; said=$(timeout "${DAIMON_JOIN_SECONDS:-240}" nice -n 19 python3 -I "$HERE/dedupe_backups.py" "$S" --apply 2>&1) || said="not finished (exit $?): $(tail -n 1 <<<"$said")"
  log "backups: $said"
}
