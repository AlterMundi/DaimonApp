# topic-switch.sh: sourced by deploy-topic.sh. The rules of an opening and a stop of a Topic (N, S, R, log).
#
# 1. A session counts as open only when its adapter stays up (adapter_up).
# 2. One act at a time on a Topic (lock_topic).
# lock_topic SECONDS: waits that long for the Topic's lock, held until this process and what it started end. Whoever calls with it already
# held (open_topic.py) passes its descriptor in DAIMON_TOPIC_LOCK_FD.
lock_topic() {
  local fd=${DAIMON_TOPIC_LOCK_FD:-}
  [ -n "$fd" ] && [ "$(readlink -f /proc/$$/fd/$fd)" = "$(readlink -f "$S/switch.lock")" ] && return 0
  exec 9>>"$S/switch.lock" && flock -w "$1" 9
}
# adapter_up: the entry's adapter runs, the same process for 6 s. "session=open" alone is what the core has recorded: it says so too when the
# adapter ends at once. Three looks at one entry that has none end it. While start-topic prepares a release, or in the middle of a crossing, there is
# no entry to judge: it is looked at again, up to 90 s in all. It does not prove that the harness answers (Claude starts with the first turn): the acceptance asks a question.
adapter_up() {
  local main entry a b n=0 end=$((SECONDS + 90))
  adapter_of() { pgrep -P "$main" -f '(^|/)daimon-[a-z-]+-adapter( |$)' | sort | tr '\n' ' '; }
  while [ $n -lt 3 ] && [ $SECONDS -lt $end ]; do
    main=$(systemctl --user show -p MainPID --value daimon-$N); entry=$(readlink "/proc/$main/exe" 2>/dev/null); a=$(adapter_of); sleep 6; b=$(adapter_of)
    [ -n "$a" ] && [ "$a" = "$b" ] && return 0
    [[ $entry = *daimon-entry* ]] && [ "$main" = "$(systemctl --user show -p MainPID --value daimon-$N)" ] && n=$((n+1))
  done
  log "the adapter does not stay up"; return 1
}
