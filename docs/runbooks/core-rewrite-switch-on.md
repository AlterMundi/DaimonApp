# Runbook: switch on #Rewrite on the new core

Design: [core-rewrite-entry](../core-rewrite-entry.md). Record cg-361995bc.
Run by CompAII after SabioAstra's review of the PR and the seed. Nothing in
this runbook touches any other topic; every other conversation stays on the
old engine.

Placeholders: `CHAT=160773344`, `THREAD` (from the creation result),
`KEY=$CHAT:$THREAD`, `PKG` (the release package), `ST=~/.local/state/daimon-rewrite`.

## 0. Preconditions

```sh
df -BG /srv | tail -1                                    # >= 100 GB free after the build
R=$(readlink -f /srv/development/debian/releases/daimon-gateway/current)
grep -A3 '^\[engine_flag\]' $R/gateway.toml             # a store is configured
FLAG=$(sed -nE 's/^store *= *"(.*)"/\1/p' $R/gateway.toml | head -1)
```

- The Gateway's `[engine_flag]` already names a store (today the M5 store).
  No `topics` entry is needed for #Rewrite: an owner record engages the flag
  for its key. `cross_engine` stays absent or `false` (isolated start): the
  serving release must include this PR, which refuses requests across
  engines before admission and cancels human routes into #Rewrite.
- Do not enable `cross_engine` (Gateway or entry) before review item 5 of
  #1582 and #1576 are merged.

## 1. Package

```sh
W=/srv/development/debian/worktrees/core-rewrite-entry   # or a fresh worktree of master after the merge
C=$(git -C $W rev-parse --short=8 HEAD)
(cd $W && CARGO_TARGET_DIR=/srv/development/debian/build/rewrite-entry-target \
  cargo build --locked --release -p daimon-entry -p daimon-adapter-claude -p daimon-engine-flag)
PKG=/srv/development/debian/releases/daimon-core/rewrite-$C
mkdir -p $PKG/bin $PKG/scripts $PKG/seed $PKG/adapters/claude-contract
cp /srv/development/debian/build/rewrite-entry-target/release/{daimon-entry,daimon-claude-adapter,daimon-engine-flag} $PKG/bin/
cp $W/scripts/m5/telegram_relay.py $W/scripts/core_rollback_guard.py $PKG/scripts/
cp $W/docs/rewrite-seed.md $PKG/seed/
cp $W/adapters/claude-contract/agent-sdk-bridge.mjs $PKG/adapters/claude-contract/
(cd $PKG && sha256sum bin/* scripts/* seed/* adapters/*/* > release.sha256)
```

## 2. Create the topic (the human's original is required)

Use Nicolás's newer go-ahead as the creation original; the older one is the
fallback. A receipt stays valid only until the Refactor topic's Claude
session is renewed: if both are refused, ask Nicolás for a fresh message in
Refactor and use its update id. Do not invent one.

```sh
G="$R/daimon-gateway --control $R/gateway.toml"
$G creation empty '{"input_ref": 674090960, "origin_topic": 444167, "name": "Rewrite",
  "reason": "First conversation on the new core: continues the migration (Nicolás, 2026-12-13)",
  "empty_profile": {"harness": "claude"}, "context_selectors": []}'
#   fallback input_ref: 674090954 (update of message 141093)
$G creation status-original 674090960                   # phase ready, topic THREAD
```

The model (Opus, latest) and effort (medium) are the new core's: they are set
in the entry's adapter arguments (step 4), not by the old profile.

## 3. The owner record: new from creation

Immediately after creation, before anyone writes in the topic:

```sh
sqlite3 -readonly ~/.local/share/daimon-gateway/state.sqlite \
  "SELECT count(*) FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.chat_id=$CHAT AND s.thread_id=$THREAD"   # 0
$PKG/bin/daimon-engine-flag "$FLAG" assign $KEY new      # {"engine":"new","revision":0,...}
$PKG/bin/daimon-engine-flag "$FLAG" owner $KEY           # new, revision 0
```

(The state path is the Gateway's `[store]`; read it from `$R/gateway.toml`
if it differs.) `assign` refuses a key with anything journaled. If the old
store shows a turn for the topic, stop: the old engine served it; create a new
topic instead (no return).

## 4. Configuration and services

`TOKEN_FILE` is TeleDaimon's bot token file
(`sed -nE 's/^bot_token_file *= *"?([^"]*)"?/\1/p' $R/teledaimon.toml`).
`POOL` is the old engine's own pool file, and `BROKER` the code that serves it.
Both engines must use the same two (see
[the account pool](../core-rewrite-entry.md#the-claude-account-pool-1628)):

```sh
CUR=/srv/development/debian/releases/daimon-gateway/current     # the link, so it follows each release
POOL=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["accountPoolFile"])' $CUR/claude-owner-profile.json)
BROKER=$CUR/adapters/claude/account-pool.py
test -f "$POOL" && test -f "$BROKER" && echo ok
```

To stay on one fixed seat instead, leave the two `account-pool` options out and
add `"--env", "CLAUDE_CONFIG_DIR=<the seat's config directory>"`.

```sh
SDK=/path/to/node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs   # the version in tests/native_fixtures/agent-sdk/package-lock.json
BRIDGE=$PKG/adapters/claude-contract/agent-sdk-bridge.mjs
CLAUDE=$(ls -d ~/.local/share/claude/versions/* | sort -V | tail -1)
test -f "$SDK" && test -f "$BRIDGE" && test -x "$CLAUDE" && echo ok
mkdir -p $ST && install -d -m 700 $ST/door
cat > $ST/entry.json <<EOF
{
  "dir": "$ST/core",
  "adapter": {"program": "$PKG/bin/daimon-claude-adapter", "profile": "agent-sdk", "args": [
    "--native", "$(command -v node)", "--native-arg", "$BRIDGE",
    "--version-arg", "$BRIDGE", "--version-arg", "--version",
    "--version-arg", "--claude-executable", "--version-arg", "$CLAUDE",
    "--option", "agent-sdk=$SDK", "--option", "claude=$CLAUDE",
    "--option", "model=anthropic:opus", "--option", "model-registry=$HOME/.config/daimon-models/registry.toml",
    "--option", "effort=medium",
    "--option", "account-pool=$POOL", "--option", "account-pool-broker=$BROKER",
    "--env", "HOME=$HOME",
    "--env", "PATH=$HOME/.local/bin:$HOME/.rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/usr/local/bin:/usr/bin:/bin",
    "--env", "LANG=C.UTF-8"]},
  "conversation": {"id": "$KEY", "name": "Rewrite", "harness": "claude", "seed_file": "$PKG/seed/rewrite-seed.md"},
  "cross_engine": false,
  "door": "$ST/door/door.sock",
  "flag_store": "$FLAG",
  "telegram": "http://127.0.0.1:18797/bot",
  "relay_secret": "$ST/relay.secret",
  "telegram_pacing_ms": 1000,
  "status": "127.0.0.1:18798",
  "ready_file": "$ST/ready.json",
  "human": "$CHAT", "being": "CompAII", "embodiment": "ITACA",
  "core": {"consultation_deadline_ms": 7200000}
}
EOF
export XDG_RUNTIME_DIR=/run/user/$(id -u)
(umask 077; head -c 32 /dev/urandom | base64 > $ST/relay.secret)systemd-run --user --unit=daimon-rewrite-relay --collect /usr/bin/python3 -I $PKG/scripts/telegram_relay.py \
  --token-file "$TOKEN_FILE" --listen 127.0.0.1:18797 --chat $CHAT --thread $THREAD \
  --journal $FLAG --human $CHAT --secret-file $ST/relay.secret --log $ST/relay.log \
  --download-api http://127.0.0.1:8081
systemd-run --user --unit=daimon-rewrite --collect -p Restart=on-failure -p KillMode=process $PKG/bin/daimon-entry $ST/entry.json
curl -s http://127.0.0.1:18798/v1/health                  # {"ok":true}
```

For voice messages add `"voice"`, with the command of `[voice]` in the old engine's
configuration (docs/core-rewrite-entry.md, "Pictures and voice of a message"), and
start the entry with a `PATH` that has `ffmpeg`. Pictures need nothing, but the
relay must be of the same release as the entry (`downloadFile`, uploads) and have
`--journal`, `--human` and `--secret-file`: it gives the entry, and nobody else, the
files of the paired human's messages that wait there.

Files over 20 MB (#1844, #1830): the cloud Bot API's getFile refuses them ("file is
too big"), so the relay downloads from the host's local Bot API server
(`--download-api http://127.0.0.1:8081`, same bot), whose getFile answers an
absolute path that the relay copies, streamed, up to `--max-download` bytes
(default 2 GiB); a local server answers getFile only once it has the whole file,
so the relay waits up to `--getfile-timeout` (900 s). The entry's `max_file_bytes`
(default 2 GiB) bounds it too. A
file the harness is not given as is (a sound Codex does not take, any file over
50 MB, a document or video) is kept in the workspace's `incoming/` (0600, named
`<first 16 hex of its sha256>-<name>`), stays with its original in the core, and
its message tells the session where it is and what it is; nothing is dropped.
A copy changed in the workspace is never replaced (the next copy of the same
file takes a free name), and never given as the file: when its original is gone
too, the entry downloads it again only while its message waits and only if it is
the same content, or tells the person, in both languages, that it was not kept
(a transcript already written still arrives, never written down again).
Downloads shorter than the size Telegram gives are asked again and never kept.
`incoming_max_bytes` (default 50 GiB) bounds the copies: the oldest go once over
it, never one younger than a day, one a message that waits needs (one that ended
uncertain, which the person may send again, included), or one a person changed.
A file an earlier run downloaded is only ever those bytes: downloaded again,
other content is told as not read. A copy is never removed while a message
takes it: choosing a copy until its receipt is written, and the last check
before a removal, exclude each other. A copy is written first in `incoming/.gateway-staging/`, the entry's own; only
what it left there goes after a day, never another file of `incoming/`. The
bound is kept by a thread of its own: a Stop never waits for it.

Going back to a release earlier than #1844 (entry and relay together):
1. Quiesce ingress and stop the entry.
2. Remove `max_file_bytes` and `incoming_max_bytes` from entry.json (the earlier
   entry refuses them), keeping a copy of the file.
3. Run `daimon-entry rollback-check $ST/entry.json` from this release. It
   writes nothing (it reads a private copy of the store) and must answer
   `{"ok":true,...}`: no original that waits (an uncertain one included)
   carries a kept file, no receipt of this release waits (a file downloaded
   and not yet decided, being written down, or kept), and no media item of
   this conversation waits in the journal (claimed or not) unless the core
   applied it or a receipt the earlier entry reads finished it: before its
   first receipt only the journal names a downloaded file. Each store (the
   journal, then the core) is opened read-only and snapshotted through SQLite
   in one read transaction, its log included, so a checkpoint meanwhile hides
   nothing; it is never initialized, and nothing is claimed or confirmed. What
   it cannot inspect (an empty, unrelated or incomplete store, or a core log
   without its store) is an error, never a pass. A durable publication hold
   in `publications.sqlite` (#1829) also blocks: an earlier entry neither
   enforces it in its admission nor can release it (the journal's own
   trigger still refuses the parts it forbids). Never release a cutover's
   hold to let a downgrade through; keep this release until that cutover
   releases it.
4. If it blocks: restore the kept entry.json, start this release, let those
   messages settle (or the person decide an uncertain one), stop it and go
   back to 2.
5. Remove `--download-api`, `--max-download` and `--getfile-timeout` from the
   relay unit, then switch both to the earlier release.

`core` also takes `turn_deadline_ms` (how long a turn may stay silent, 30
minutes by default) and `turn_max_ms` (how long it may run in all, 12 hours).
From #1680 the first no longer bounds a turn that works: leave it out unless
a hung turn should be found sooner or later than that.

A report that background work wrote outside any turn, and whose request the core
cannot tell for certain, is sent to nobody: look for it in
`conversations[].kept_texts` of `GET /v1/observe`. The first one of a
conversation gives its human one notice, left out where it could reveal one
human's private work to another. A report held by a Stop is a
pending delivery there, and a handover waits until it was published (Resume).

### 4a. From one fixed seat to the pool

For an entry that already runs with `CLAUDE_CONFIG_DIR`. Its native session goes
on: the pool finds it on the seat that holds its history.

1. That seat is in the pool: `python3 -B $BROKER report $POOL` lists its slot,
   and `failover` is `true` (without it a session waits for its own seat).
2. No turn is running: `curl -s 127.0.0.1:18798/v1/observe`.
3. Use a package with #1628 step 2. In `$ST/entry.json`, `adapter.args`: remove
   the `--env` `CLAUDE_CONFIG_DIR=...` pair, add the two `--option` pairs above,
   keep `--env HOME=...`. Restart `daimon-rewrite`.
4. After one message, `report` shows a session more on that slot
   (`pinnedSessions`), and `observe` the same `native_session`.

To go back, stop the entry when no turn runs, remove the two options and set
`CLAUDE_CONFIG_DIR` to the seat the session is on **now**: the others hold an
older copy of its history.

### 4b. The local door: work from old-engine conversations (#1694)

Both sides need a build that includes #1694. Entry first, Gateway second; in
between, requests to #Rewrite are refused as before.

1. Entry: new package (step 1), `install -d -m 700 $ST/door`, add
   `"door": "$ST/door/door.sock"` to `$ST/entry.json`, start the unit with the new
   package. `stat -c %a $ST/door/door.sock` is `600`. Once #Rewrite has taken a
   request, an entry from before #1694 cannot read its store.
2. Gateway: in the profile's `[engine_flag]` add, with absolute paths,
   `doors = { "CHAT:THREAD" = "/.../daimon-rewrite/door/door.sock" }`
   (`cross_engine` stays off), and deploy a release from master as usual.
   A release from before #1694 ignores that key and refuses requests again.
3. Check: from the Integradora, `session_request` to selector `tTHREAD`. The
   tool's answer has `new_engine.accepted_as`; both topics show the request
   once; the result wakes the Integradora. With the entry stopped the answer
   has `new_engine.waiting`, and the request is taken when it is back.

The seed is read only when the conversation is created in the entry's store,
i.e. on the first start. A second entry for the same key refuses to start
(writer lock beside the flag store).

### 4c. An `entry.json` from before #1721

The entry refuses a field it does not know. Before the first start with a
package that has #1721, remove `remote` from `entry.json`. An earlier package
starts without it too.

From that start a new consultation is refused, whatever the store allowed
before. One that was already open (only with `cross_engine` on) is not closed:
at its deadline (`consultation_deadline_ms`) the conversation is told that it
expired without an answer. An answer the old engine still gives comes before
that as the result of a session request.

## 5. Verify the requirements

**1. One writer, one entry.**
- `daimon-engine-flag $FLAG owners` names $KEY `new`; the entry log shows no
  refusal; `journalctl --user -u daimon-rewrite`.
- Nicolás writes one message in #Rewrite (Telegram): the reply comes in the
  thread, replying to it; `$FLAG journal $KEY` shows the update journaled
  and applied; the old store has 0 turns for the topic.
- Interruption: `systemctl --user stop daimon-rewrite`, a message is sent,
  nothing answers, `journal $KEY` shows it unapplied; start the unit: it is
  answered once.

**2. A first turn that continues the work.**
- The first reply shows the seed was read (it names the repo, the open PRs
  and the next task); ask it to open `docs/core-rewrite-entry.md` and the
  worktree, and to answer about them.
- `systemctl --user restart daimon-rewrite`; `curl -s 127.0.0.1:18798/v1/observe`
  shows the same `native_session` for $KEY before and after; the next human
  message is an original with `author.kind = human` and its literal text.

**3. Isolated start (coordination off).**
- Without a door (4b), from the Integradora a `session_request` to #Rewrite (selector `tTHREAD`)
  is answered `session_request_rejected` with the reason; `$FLAG journal $KEY`
  shows no session_request item.
- In #Rewrite, ask it to consult another topic: it answers that the
  consultation was refused; `$FLAG journal` of that topic shows nothing.
- `/status` in #Rewrite: one "not available" notice; the topic keeps serving.
- A message routed to #Rewrite from DaimonApp shows as cancelled there; no
  Telegram post in #Rewrite.
- The exchange both ways stays for when `cross_engine` is enabled (after
  review item 5 and #1576), measured as `tests/core_journeys/j_rewrite_entry.py`
  does.

## 6. Disable the entry for #Rewrite (rollback of the switch-on only)

There is no way back to the old engine (Nicolás, 2026-12-13). To take
#Rewrite out of service without touching any other topic:

```sh
systemctl --user stop daimon-rewrite daimon-rewrite-relay
```

The owner record stays `new`: the old engine keeps journaling #Rewrite's
items and serves nothing there (one writer, nothing lost). Starting the units
again applies what was held, once. If #Rewrite must be abandoned, say so in
the topic and create a new one; never `assign` it to `old` or run R3 on it.
A Gateway release without `[engine_flag]` must not be deployed while the
record exists (that release would serve #Rewrite beside the entry).

### 6a. Rolling back a core release: held messages (#1822)

`deploy-core.sh --rollback` (or a deploy of an older release) must not move an
entry whose store holds a message for a human decision onto a release that does
not know held messages: that release would treat it as an ordinary unanswered
message and, after the next compaction, quote it in its continuity record
without the human's say (review r4 of #1838). A release knows them when its
`bin/daimon-entry` carries the line `daimon-entry store-features` prints
(`... held-originals`). `scripts/core_rollback_guard.py STORE RELEASE_DIR`
answers for one store: exit 0, it may move (a release that knows held messages
is checked first, so its stores are not read); exit 3, held, with the reason;
exit 4, the store exists but cannot be read (locked, corrupt), which also keeps
the entry where it is but is an error to look at, not a hold. Every release from
this one on ships the guard in `scripts/`; it may also be installed beside the
deploy script (`releases/daimon-core/core_rollback_guard.py`), which it then
prefers. Install it there before the patched deploy script runs: an entry
`held-pending` names whose releases (target, source, previous) ship no guard
cannot leave the list without one (a FAILURE, exit 5). Tests:
`scripts/core_rollback_guard_test.py`.

The deploy script lives outside the repository; the guard is the patch
`docs/runbooks/deploy-core-held.patch` (`patch deploy-core.sh <
docs/runbooks/deploy-core-held.patch`; `scripts/deploy_core_held_test.sh
[DEPLOY_CORE_SH]` runs a copy through the cases below in a sandbox;
`scripts/sabioastra-1838-r7-probes.sh DEPLOY_CORE_SH` and
`scripts/sabioastra-1838-r8-probes.sh DEPLOY_CORE_SH`, from the repository
root, run SabioAstra's r7 and r8 reproductions on the same fixtures). With it:

- One `deploy-core.sh` runs at a time (`releases/daimon-core/.deploy.lock`);
  a second is refused with exit 5 and changes nothing.
- `current` is published only as a link naming exactly the checked release:
  `previous` is recorded first (written, then read back as the release
  `current` named); if that fails the deploy aborts (exit 5) and says what
  both links name. If `current` then cannot be replaced, `previous` is put
  back (checked) and the deploy aborts (exit 5) before any stop, unpin or
  start, with `held-pending` as it was. Before an entry's target is started,
  `current` must still name it.

- Before `current` moves, every entry that will restart is pinned to the
  release it runs (its `entry.json` and units name that directory, checked),
  and one `systemctl --user daemon-reload` of those pins must succeed (also
  on a retry whose files are already pinned), so a crash restart before its
  own turn does not load the new release. A unit file that exists but cannot
  be inspected (`systemctl --user cat` fails; or any entry the pending deploy
  names), a pin or that reload failing, aborts the deploy there: exit 5,
  `current` not moved, nothing restarted, `held-pending` kept.
- The guard runs then (the guard of the target, of the release the entry runs,
  or of the previous current): an entry with a known hold is not disturbed.
- It runs again once the entry is stopped and both its units are confirmed
  inactive, when no refusal can hold another message: a hold that came during
  the idle wait leaves the entry started again on the release it ran, and
  that recovery must come back open. The same holds on an automatic rollback.
- A stop that fails (or leaves a unit active), a switch or reload that fails,
  or a recovery that does not come back, keeps the entry on the release
  it ran and is a **FAILURE** in the log (`FAILURE N: …`), exit 5: a person
  looks before anything else runs. Every recovery onto the source is checked
  like a start (the start command, each unit active, the session open) and
  logged either `back on SRC: session=open` or `RECOVERY FAILED: not back on
  SRC (start …; units: …; session=…)`.
  Restoring the source's pins is itself checked; when it fails the entry is
  left stopped rather than started through the wrong link.
- Every start is checked: the start command, each unit (the entry and, where
  it has one, its relay) active, and the session open. An entry that is open
  with a failed relay is a FAILURE (exit 5), kept pending.
- Goals waiting behind routine turns (#1840): moving an entry off a release
  with the wake class (its `bin/daimon-entry` carries
  `goals_waiting_behind_routine`) onto one without it needs its
  `/v1/health` to report `rollback.safe == true`, asked at rest (no running
  turn, no pending delivery) immediately before its stop. `false` (with the
  goals named), a missing field, an error, or no answer keeps the entry on
  its release, not stopped: a FAILURE, exit 5, pending. That answer is only
  an early refusal: a goal may be admitted between it and the stop. So once
  the entry and its relay are confirmed stopped (nothing admitted any more),
  the source release's own binary is asked again on the quiescent store,
  read only: `daimon-entry rollback-safe ENTRY.json` (exit 0 with
  `{"safe":true}`; 3 not safe, with the goals; 4 the store could not be
  read; 2 usage). Anything but exit 0 with `safe` true, including a source
  binary without the subcommand, starts the entry again on its source
  (checked) and is a FAILURE, exit 5, pending: nothing is switched. Pause or
  settle those goals, then `--resume`. A source release before the field is
  not asked (the held-message guard decides); nor is a move onto a release
  with it.
- The idle wait is bounded (`DEPLOY_IDLE_MAX`, 7200 s). A writer the service
  manager shows stopped (inactive or failed) is not waited for: nothing runs
  to interrupt, and the stopped-store guard still decides. A writer that runs
  and never comes to rest is not interrupted: it is kept on its release as a
  FAILURE (exit 5), pending.
- A failed deploy rolls back automatically to exactly the release it
  replaced (captured at its start, passed as `--rollback-to REL`; never
  re-read from `previous`, which another writer may have changed). It keeps
  `held-pending`, which the rollback then accounts for, and removes it only
  when every entry is done. The rollback undoes the moves of that run and
  nothing else: each entry the run switched to its target is recorded at the
  switch (`~/.local/state/daimon-N/.deploy-moved`: source, target, and
  whether a staged config was installed; a record that cannot be written
  undoes the switch). Only a recorded entry returns, and one that moved with
  a staged config returns with the source's own `entry.json.before-TARGET`
  (installed and verified like a staged file, under every check below; if it
  is gone the entry stays where it runs, pending). The rollback never
  installs a staged `entry.json.next` nor runs a hook (a file staged for it
  is kept and named in the log). An entry the run did not move is never
  restarted by it: a FAILURE of that run stays pending as one (exit 5), an
  entry whose files differ is pinned where it runs and stays pending, an
  unchanged one is accounted for where it runs (a listed one: units, open
  session, guard). A failure in publishing the links is not rolled back
  automatically: exit 5 for a person.
- An entry left stopped because its own configuration could not be verified
  back (a failed restore before or after a switch, or after a failed start)
  is marked `~/.local/state/daimon-N/.deploy-unrecovered`. While any entry is
  marked there is no automatic rollback (it would start that entry on
  another release's configuration), and every later run (`--resume`, a named
  deploy) leaves it untouched, its `entry.json.before-*` too, as a FAILURE
  (exit 5, pending). A person puts its own `entry.json` back (from
  `entry.json.before-RELEASE`), checks it, removes the marker, then runs
  `--resume`. An older `entry.json.before-RELEASE` that differs from the one
  about to be written is kept aside as `entry.json.before-RELEASE.kept-TIME`,
  never overwritten.
- Media files and publication holds (#1844, #1862): on every downgrade (a
  `--rollback`, the automatic rollback, a deploy naming the recorded
  `previous`, or a `--resume` of one of them: `held-pending.downgrade`), and
  moving an entry off a release with #1844's media format (its
  `bin/daimon-entry` carries `daimon-entry rollback-check`) onto one without
  it, or off one with #1862's publication hold (`daimon-entry
  publication-hold`) onto one without it, the stopped entry is asked by the
  source release's own
  `daimon-entry rollback-check` (above: it reads a private copy and writes
  nothing), on the `entry.json` that is active once a staged
  `entry.json.next` is installed and its hook has run (the configuration the
  target starts with, which must leave out `max_file_bytes` and
  `incoming_max_bytes`). Anything but exit 0 with `{"ok":true}` puts the
  source's `entry.json` back (the staged file is kept), starts the entry
  again on its source (checked) and is a FAILURE, exit 5, pending. Its
  publication-hold blocker keeps a held journal on a release that knows the
  hold, also on the automatic rollback to a media-aware predecessor. An
  upgrade onto a release with the format (and the hold, when the source has
  it) is not asked, nor is a source with neither (it holds no such receipts
  or holds). On a downgrade between two media-aware releases the check is
  conservative (a kept file not yet settled also blocks). The relay
  unit's `--download-api`, `--max-download` and `--getfile-timeout` are not
  rewritten by the deploy: remove them first (step 5 above); an earlier
  relay that refuses them does not start, which the start check reports.
- A deploy never edits a goal. The live script's `restore-goal.py` call
  (which set the goal `active`, raised its revision and cleared `paused_by`
  and `braked` while the entry was stopped) is removed: the core pauses a
  goal only for a human's stop or pause, never for a restart, so that call
  could only undo a human's pause or a loop brake, after the stopped-store
  decision. The target starts on the store exactly as it was decided.
- Every entry `held-pending` names is accounted for in every mode (a named
  deploy, `--resume`, the automatic rollback), also when its `entry.json`
  is gone or names no release: a FAILURE (exit 5), left untouched and kept
  pending, while the other entries go on. Its unit files are still pinned
  to the release they run (when they follow `current`), and that reload must
  succeed, before `current` moves; otherwise the deploy aborts with the link
  where it was. Once the config is back, the next `--resume` or deploy sees
  the entry on that release and asks the guard for the real move.
- A listed entry leaves `held-pending` only when the guard lets its store be
  on the target, also when it is already there (unchanged): otherwise it is
  held again (exit 3). With no guard to ask (none beside the script, none in
  the releases involved) it is a FAILURE (exit 5) and stays pending: a
  missing guard is never a pass for it.
- A staged `entry.json.next` is installed before anything checks what the
  target starts with: copied aside as `entry.json.before-RELEASE`, then
  copied in and renamed over `entry.json`, each step verified. If any step
  fails, `entry.json` stays the source's, the staged file and its hook are
  kept, the entry is started again on its source (checked) and the deploy
  fails (exit 5, pending): the target is never started on a configuration
  that was not installed. The staged file is set aside
  (`entry.json.next.installed-RELEASE`) only once every check has passed
  (verified: a failed set-aside is a FAILURE on the source, never a start on
  the target), and put back on its own if the switch then fails.
- Every check reads the entry's canonical store, `~/.local/state/daimon-N/core`
  (the guard, `rollback-safe` and `rollback-check` alike), so the
  configuration the target starts with must open it, named by an absolute
  `dir` outside the releases tree (no `/daimon-core/` in it: the switch and
  the pins rewrite release references, which then never touch the store):
  an active or staged `entry.json` whose `dir` is another directory, or a
  path through a release (`releases/daimon-core/A/data`), or a hook that
  points it elsewhere, is refused (kept on the source, pending): moving a
  store is a separate migration, not a deploy. Early refusals stay (before
  the stop, and the guard once stopped); the final checks run with the
  writer stopped after every install and hook, on exactly the configuration
  the target starts with: its store directory, the held-message guard (a
  hold a hook set is a hold, exit 3: the source's config back, the staged
  file kept, the entry started again on its source), `rollback-safe` and
  `rollback-check`; the directory is checked once more after the switch's
  rewrite. Every live entry uses `~/.local/state/daimon-N/core`.
- Before any start on the source after its files changed (a failed switch,
  or a refusal after the staged file was installed), the source's own
  `entry.json` is put back from `entry.json.before-RELEASE` and its pins
  restored, each verified, and the reload must succeed; otherwise the entry is
  left stopped (exit 5, pending) with the surviving files named. After a
  failed start on the target, if the source's `entry.json` cannot be put
  back, there is no automatic rollback (it would start the source on the
  target's configuration).
- Any pin written before `current` moves is reloaded before it moves,
  whatever was decided for that entry (held, failed, missing guard, refused).
- A held or unreadable entry stays pinned there; the log and
  `~/.local/state/daimon-N/rollback-held.txt` say why. Exit codes: 0 done,
  1 a session did not come back open, 3 held, 4 unreadable store, 5 a service
  operation failed. Holds never roll back automatically, and
  `releases/daimon-core/held-pending` names the target and every entry not
  done: held, unreadable, failed, or still not open.

Then:

1. The human resolves the held messages (`/dismiss`, `/renew`, or `resolve`);
   for exit 4, find why the store could not be read; for exit 5, fix the
   failed service operation (the log's `FAILURE` and `ABORTED` lines).
2. `deploy-core.sh --resume` touches only the entries `held-pending` names:
   the others, and their staged `entry.json.next` or hooks, are left alone.
   It never moves `current`: a pending target that is not the published
   release is stale and refused (exit 5); name a release for a full deploy.
   An entry already on the target leaves the list only once its units run
   and its session is open; one that fails stays in it. If `held-pending`
   cannot be written the run says so (exit 5). Running the same target again
   (`deploy-core.sh B`) is a new deploy of every entry, which also keeps a
   still held entry where it is (exit 3 again) and keeps a listed entry
   whose session is not open.
3. Do not run `--rollback` again: while a deploy is pending it is refused,
   because it would undo the entries already moved. To abandon the pending
   deploy, name the release to go to (`deploy-core.sh A`): entries already on
   it are unchanged and lose their stale `rollback-held.txt`.

Rolling forward to a release that knows held messages needs no human.
