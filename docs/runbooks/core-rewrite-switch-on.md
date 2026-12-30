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
python3 -B $W/scripts/v1_acceptance.py --release HEAD || exit 1    # the commit's whole run passed on master
(cd $W && CARGO_TARGET_DIR=/srv/development/debian/build/rewrite-entry-target \
  cargo build --locked --release -p daimon-entry -p daimon-adapter-claude -p daimon-engine-flag)
PKG=/srv/development/debian/releases/daimon-core/rewrite-$C
# The binaries say which commit they are of (git gives it to the build). One of a changed tree, or of
# another commit, is not a release: no acceptance report can be made for it.
python3 -B $W/scripts/v1_acceptance.py --release HEAD --bin /srv/development/debian/build/rewrite-entry-target/release || exit 1
mkdir -p $PKG/bin $PKG/scripts $PKG/seed $PKG/adapters/claude-contract
cp /srv/development/debian/build/rewrite-entry-target/release/{daimon-entry,daimon-claude-adapter,daimon-engine-flag} $PKG/bin/
cp $W/scripts/m5/telegram_relay.py $PKG/scripts/
cp $W/docs/rewrite-seed.md $PKG/seed/
cp $W/adapters/claude-contract/agent-sdk-bridge.mjs $PKG/adapters/claude-contract/
(cd $W && cp --parents $(cat scripts/topic/release-files.txt) $PKG/)   # v1-acceptance-record.json: fetched before with scripts/v1_acceptance.py
(cd $PKG && find . -type f ! -name release.sha256 -printf '%P\0' | sort -z | xargs -0 sha256sum > release.sha256)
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
# Write entry.json (step 4) first: the report reads it. It refuses until every row the topic uses is
# shown or has the person's word (../ecosystem-capability-catalog.md, "The gate of a move").
# A topic that Claude ever served: give --session every transcript of its Claude sessions, the copy in each
# account's folder too (ACCOUNTS/*/projects/*/SESSION_ID.jsonl). Without them the report names each session
# it did not read and does not set mcp_servers, so mcp-per-topic holds the move. Leave it out for another topic.
python3 -B $W/scripts/topic_acceptance.py $KEY --entry $ST/entry.json --flag $PKG/bin/daimon-engine-flag \
  --store ~/.local/share/daimon-gateway/state.sqlite --gateway $R/gateway.toml --out $ST/acceptance.json \
  --session TRANSCRIPT...
$PKG/bin/daimon-engine-flag "$FLAG" assign $KEY new $ST/acceptance.json      # {"engine":"new","revision":0,...}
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
  "adapter": {"program": "{release}/bin/daimon-claude-adapter", "profile": "agent-sdk", "args": [
    "--native", "$(command -v node)", "--native-arg", "{release}/adapters/claude-contract/agent-sdk-bridge.mjs",
    "--version-arg", "{release}/adapters/claude-contract/agent-sdk-bridge.mjs", "--version-arg", "--version",
    "--version-arg", "--claude-executable", "--version-arg", "$CLAUDE",
    "--option", "agent-sdk=$SDK", "--option", "claude=$CLAUDE",
    "--option", "model=anthropic:opus", "--option", "model-registry=$HOME/.config/daimon-models/registry.toml",
    "--option", "effort=medium",
    "--option", "account-pool=$POOL", "--option", "account-pool-broker=$BROKER",
    "--env", "HOME=$HOME",
    "--env", "PATH=$HOME/.local/bin:$HOME/.rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/usr/local/bin:/usr/bin:/bin",
    "--env", "LANG=C.UTF-8"]},
  "conversation": {"id": "$KEY", "name": "Rewrite", "harness": "claude", "seed_file": "{release}/seed/rewrite-seed.md"},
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
(umask 077; head -c 32 /dev/urandom | base64 > $ST/relay.secret)
# The two units, as in ../core-rewrite-entry.md, "The entry's units": both run RELEASES/current/scripts/topic/start-topic. The relay's
# ExecStart ends with --token-file TOKEN_FILE --listen 127.0.0.1:18797 --chat CHAT --thread THREAD --journal FLAG --human CHAT
# --secret-file ST/relay.secret --log ST/relay.log --download-api http://127.0.0.1:8081
systemctl --user daemon-reload && systemctl --user enable --now daimon-rewrite-relay daimon-rewrite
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
   reads what blocks from a private copy of the store and must answer
   `{"ok":true,...}`: no original that waits (an uncertain one included)
   carries a kept file, no receipt of this release waits (a file downloaded
   and not yet decided, being written down, or kept), and no media item of
   this conversation waits in the journal (claimed or not) unless the core
   applied it or a receipt the earlier entry reads finished it: before its
   first receipt only the journal names a downloaded file. Each store (the
   journal, then the core) is opened read-only and snapshotted through SQLite
   in one read transaction, its log included, so a checkpoint meanwhile hides
   nothing; it is never initialized, and nothing is claimed or confirmed. It is
   no read-only probe, though: where nothing blocks and the earlier entry needs
   something of the requests of projects, it opens the core itself, which first
   writes its normal recovery after a crash, as at any start, and then leaves
   that for the earlier entry in a transaction of its own. With `--look` it
   only answers, and writes nothing. What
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
from its deadline (`consultation_deadline_ms`) on, the conversation is told that
it is still open, and it can close it (`report`). An answer the old engine
still gives is its result.

### 4d. Its memory: the harvest from its first day (#1828)

A topic that moved enters the daimon's memory harvest on the day it moves, once
its entry has answered: one question per sleep, collected by the next sleep,
written in the memory by hand (DMK's `consolidate --apply`). What was lived
before the move is not harvested now: it stays in the old engine's store. It
needs the DMK release whose changelog says that a moved Topic is asked only about
what it lived in the new core; with an earlier one the question goes back
to before the move and a memory can be written twice.

1. In the harvest profile (`profile` in `sueno.json`), add to
   `inventory[].entries`: `{"entry": "$ST/entry.json", "name": "NAME", "conversation": "$KEY"}`,
   and to `transcript_roots` the native transcripts of its harness, if they are not there.
2. In `sueno.json`, add `$ST/entry.json` to `watch.entries`, so that no sleep
   starts while the person writes in it.
3. `session_harvest.py status --profile PROFILE` reads the profile and changes
   nothing. A profile it refuses holds every sleep: put the kept copy back.
4. After the next sleep, its report (`state_dir/nights/DATE/report.md`) names the
   topic, with the time its first question starts from: not before the move.

To take it out, remove the pair from the profile (`entries`). Its answers
stay, and its items not applied yet are held until it is there again.

### 4e. A being with no Telegram

Its person has DaimonApp alone, so in steps 3 and 4:

- `entry.json` has `"app_home": "CHAT:THREAD"`, the general of the app, and neither `telegram` nor
  `relay_secret`; `human_identity` names the person with a `web` identifier. There is no relay unit,
  `relay.env` or token file, and the entry's unit has no `After=` of a relay. An entry with both homes,
  or with none, does not start and says so.
- The model Topic of `open-topic.json` is made the same way: what is opened from it has its `app_home`,
  gets no relay, and what the opener has to say to the person is said in the app. `ports` stays as it is.
  Its alerts say that the person was told only once the Gateway says that the app shows it.
- In `gateway.toml`: `[telegram] enabled = false` with no token file; `topics` and `new_topic_door` in
  `[engine_flag]`, without which nothing opens or moves by itself; `global_stop` for `/stop all`.
- Its general can be the first to move: with its name in `moves.allow`, its next message from the app
  moves it. A move passes only with the Gateway's receipt that the app shows each part of the answer: with
  the Gateway down it is `answered, delivery not confirmed`. Only the Topic of `moves.repairs` has to be on the new core before, born there. The other
  Topics move at theirs.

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

## 5b. Update every Topic, and go back

```sh
export XDG_RUNTIME_DIR=/run/user/$(id -u); R=/srv/development/debian/releases/daimon-core
$R/REL/scripts/topic/daimon-release use REL        # changes nothing if REL does not read one of them, and says which
$R/current/scripts/topic/daimon-release status     # until `on another release: 0`
```

That is all: each Topic crosses by itself between two of its turns, and the way back is
`use` of the release before. One that has not crossed says what it waits for; let it end, or
ask that Topic to end it. One that did not open goes on in the release it had, with its
alert: mend it with another release, or `use` the same one again to try once more. One that
no release can take is asked again by itself every ten minutes: repair what `status` names, or
`use` a release that takes its state. So that a Topic does not attend, `/stop` in it, or
`open_topic.py close tN` when it is idle (its next message opens it again): `systemctl --user stop`
does not keep it down, as the opener starts one that has unfinished work. Rules:
[One pointer](../core-rewrite-entry.md#one-pointer).

**A being with no Telegram** (`app_home` in its entries' configuration) has no release to go
back to from before that setting: such a release does not know how to serve it. An entry whose
`current` is set to one stays on the release it has, keeps serving, and its health says "this
being has no Telegram, and REL cannot serve a being without it"; `rollback-check` says it too. `use REL` asks
first, says that same sentence once, and changes nothing: also while none of its Topics has opened yet.
A release says it by its number (`state` of `takes-over`, 5 or more), and by nothing else: with less, or no answer, `current` stays.
The release that brought `app_home` itself says 4, so it is not one to go back to either.
To take a change back there, publish a later release without it. Never add `telegram` to go
back: the being has no bot, and its person would read nothing.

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
