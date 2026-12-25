# topic-switch.sh: sourced by deploy-topic.sh. The rules of an opening and a stop of a Topic (N, S, R, log).
#
# 1. A session counts as open only when its adapter stays up (adapter_up).
# 2. The copies of core/ that the crossings leave have a bound (join_backups).
# 3. One act at a time on a Topic (lock_topic).
# lock_topic SECONDS: waits that long for the Topic's lock, held until this process and what it started end. Whoever calls with it already
# held (open_topic.py) passes its descriptor in DAIMON_TOPIC_LOCK_FD.
lock_topic() {
  local fd=${DAIMON_TOPIC_LOCK_FD:-}
  [ -n "$fd" ] && [ "$(readlink -f /proc/$$/fd/$fd)" = "$(readlink -f "$S/switch.lock")" ] && return 0
  exec 9>>"$S/switch.lock" && flock -w "$1" 9
}
# adapter_up: the entry's adapter runs, the same process for 6 s. "session=open" alone is what the core has recorded: it says so too when the
# adapter ends at once. It does not prove that the harness answers (Claude starts with the first turn): the acceptance asks a question.
adapter_up() {
  local main a b; main=$(systemctl --user show -p MainPID --value daimon-$N)
  adapter_of() { pgrep -P "$main" -f 'adapter' | sort | tr '\n' ' '; }
  for _ in 1 2 3; do a=$(adapter_of); sleep 6; b=$(adapter_of); [ -n "$a" ] && [ "$a" = "$b" ] && return 0; done
  log "the adapter does not stay up"; return 1
}
# join_backups: the old backups of the Topic share the workspace files that are the same (dedupe_backups.py). None is deleted: the stores in them
# are kept. It never makes a switch fail, and what it does not finish in its time the next one goes on with.
join_backups() {
  local said; said=$(timeout "${DAIMON_JOIN_SECONDS:-240}" nice -n 19 python3 -I "$HERE/dedupe_backups.py" "$S" --apply 2>&1) || said="not finished (exit $?): $(tail -n 1 <<<"$said")"
  log "backups: $said"
}
