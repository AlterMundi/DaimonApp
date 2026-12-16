# Core rewrite M5: move one test conversation and roll it back

Status: **run live on 2026-12-12 (14:14-14:50Z).** StopTest moved to the new
core and back; every other conversation stayed on the old engine. The Gateway
now serves gateway-2026.12.12.2, without an `[engine_flag]` section (see
Results).

Scope for now (Nicolás, 2026-12-11): prove the tooling by moving ONE test
conversation on ITACA to the new core with R2 and rolling it back with R3.
Nothing of the old engine is removed. Every other conversation stays on the
old engine throughout; any anomaly aborts the handover and rolls back.

## The test conversation

**StopTest** (`160773344:472883`, Gateway session 82), CompAII's synthetic
stop-word test topic created on 2026-12-08.

- No human work in flight: its only turns (two, both failed on 2026-12-08)
  ran synthetic `sleep 121` / `sleep 122` instructions; no turn is running,
  no console process exists for it, no gateway goal, no pending consultation.
  Its native Claude session has no goal (goal read: `{"goal": null}`).
- Canary (`472406`) was rejected: it is the deploy canary target
  (`[gateway.canary] target = "Canary"`), so every deploy writes to it and a
  deploy during the test would cross the move.
- What it carries: one bot-authored original (the topic's creation message,
  not a human original; the translation does not carry bot updates), one
  instruction `retained_unsent` and one `uncertain` (the 2026-12-08
  synthetic stop tests).

## R1 on StopTest (read-only, 2026-12-11)

On a snapshot of the live store (`continuity snapshot`, `VACUUM INTO` over a
read-only connection), with the M4 build of the old engine:

```text
2026-12-11 itaca session=82 verify=ok rows=21 originals=1 files=0 losses=0 rebuildable_not_carried=22 absent=0
2026-12-12 itaca session=82 verify=ok rows=21 originals=1 files=0 losses=0 rebuildable_not_carried=22 absent=0  (M4 2aea0f16 build)
```

- export: `ok`, 0 losses, 0 inconclusive, 84 tables carried, 2 turns, 1 goal
  record (native), native session present, 0 discrepancies;
- verify `--exact` with the Claude goal read at both ends
  (`adapters/claude/goal-read.py`): `store_restored_exactly`, native goal
  `verified`, `ok: true`;
- isolated restore into an empty directory: restored and verified exactly;
- `continuity check` over the whole store (73 conversations): 72 restore
  exactly; session 28 has 22 losses (the known attachments recovery case),
  StopTest is clean.

## Rehearsal on a copy, and what it found

The whole M5 sequence is rehearsed offline on a scratch copy: the R1 restore
of StopTest as the old store, a scratch flag store, the test entry as the new
core with the reference adapter, and the driver below (preflight, R2, two
messages, stop and resume, R3, status). StopTest itself is never touched.

The first rehearsals (2026-12-11) aborted cleanly and found four defects. Their
fixes and tests now live on the M4 branch (`4eb19266`, `4fecbb0e`):

| # | Finding | Fix |
|---|---|---|
| 1 | R2 verify failed: the core's retry sweep turned an imported `retained_unsent` original (`retry_at` 0) into `queued` while the copy was dormant under the handover hold | The sweep skips conversations under a handover or dormant hold; retried once activated |
| 2 | After R3 an instruction carried in the bundle and answered by the new core stayed `retained_unsent` in the old store (could run twice, C4) | `to-old` settles it |
| 3 | Answers the new core gave to web originals and carried instructions did not become old-engine turns (C2) | `to-old` adds `core:<original>` turns, as for Telegram |
| 4 | An instruction journaled for the new engine carried only its id | The journal payload carries its text (journey on M4) |

**Rehearsal on 2aea0f16 (2026-12-12 08:19Z), on a fresh read-only snapshot:**
R1 export/verify `--exact` (native goal verified)/restore ok, 21 rows, 0
losses. R2: ledger before 0 obligations, verify clean (instructions keep
`retained_unsent` and `uncertain`), flip to revision 1, ledger after 0
events, none undelivered. Two messages answered once, the second remembering
the first; stop shows `stopped`, resume serves. R3: quiet under the hold,
`yield-writer`, `end-writer`, export, `to-old` (`carry` 0, `carry_web` 0,
`carry_instructions` 0), import of 24 rows, no original lost, the retained
instruction the new core served settled (`accepted`) in the old store, the
uncertain one still uncertain, the exchanges as turns of the old history,
flip back to revision 2, ledger after with every event receipted. Flag
history: two flips, no abort.

StopTest asks no other conversation and is asked by none, so its ledger is
empty and the rehearsal checks only that it stays consistent; the ledger with
events crossing engines is covered by `j_flip_old.py` and
`crates/daimon-engine-flag/tests/obligations.rs` on M4.

## The package

`/srv/development/debian/releases/daimon-core/core-m5-<commit>/` beside the
Gateway releases, inert until the run starts it:

- `bin/`: `daimon-test-entry` (the only host of the new core today),
  `daimon-claude-adapter` (`sdk` profile), `daimon-engine-flag`,
  `daimon-continuity-bridge`;
- `scripts/telegram_relay.py`: the test entry speaks plain HTTP only; the
  relay listens on loopback, reads the bot token from TeleDaimon's token file
  (never on a command line or in the core's configuration), refuses
  `getUpdates` (TeleDaimon stays the only poller) and forwards only
  `sendMessage`, `sendMessageDraft` and `setMessageReaction` for StopTest's
  chat and thread;
- `release.json`: commit and SHA-256 of every file.

It is built from master (with M4) plus this branch, which adds only the
driver, the relay and this record. The Gateway release itself is built from
master by the train.

The driver is `scripts/m5/m5_move.py PLAN.json STEP` (steps `preflight`,
`r2`, `say-new`, `control-new`, `r3`, `say-old`, `status`). It runs the
runbooks' steps in order, checks each before the next, aborts the handover on
any anomaly and appends counts, ids and digests (never message text or
account details) to `WORK/moves.jsonl`.

Cross-session obligations (M4 r8) are verified on the ledger, not carried:
before each move and after each release the driver reads `daimon-engine-flag
STORE obligations KEY` and stops if any event lacks its receipt or if events
were lost. R3 no longer carries results (`carry_results` and
`instruction_result` are gone); it journals only `carry` (Telegram),
`carry_web` and `carry_instructions` (instructions the new core never sent to
its harness: `admit KEY new session_request return carry:instruction:ID
'{"carry_instruction": ID}'`). Answers to instructions the new core ran
return through the ledger and are receipted there by the requester's owner.

## Live configuration

- Flag store: `~/.local/state/daimon-engine-flag/flag.sqlite`, named by the
  Gateway profile (`[engine_flag] store = ...`, added to the train's profile
  template) and by the new core.
- New core state: `~/.local/state/daimon-core-m5/` (`core/` store and web
  history, `adapter/` adapter state, `entry.json`, `ready.json`,
  `relay.log`). Conversations: StopTest only, harness `claude`, Telegram
  home `[160773344, 472883]`, `telegram_poll: false`, `id_space: "n"`, flag
  engine `new`, no `assign` (a conversation without an owner record is the
  old engine's).
- Adapter: `daimon-claude-adapter --profile sdk --native
  ~/.local/share/claude/versions/2.1.325 --env CLAUDE_CONFIG_DIR=<one pool
  seat> --env HOME=... --env PATH=...`. The new core has no pool rotation yet
  (gap below).
- Units: transient user units `daimon-core-m5-relay.service` and
  `daimon-core-m5.service` (`systemd-run --user`), so stopping them is one
  command and nothing restarts by itself. That command also ends the turns
  under way: to keep them over a restart, add `--property=KillMode=process`
  ([ADR 0009](adr/0009-production-adapters.md), point 9).

## Deploy (after PR #1535 is on master)

Templates ready in `~/.local/state/daimon-core-m5/`: `gateway-engine-flag.toml.in`
(the `[engine_flag]` section), `entry.json.in` (new core, flag engine
`new`, same store) and `plan.json.in` (driver plan). `@PKG@` and
`@RELEASE@` are filled in at step 5.

```sh
DDIR=/srv/development/debian/worktrees/daimonapp-train-20261209b/deploy/daimon-deploy
ST=~/.local/state/daimon-core-m5
# 1. preconditions
gh pr view 1535 -R AlterMundi/DaimonApp --json state   # MERGED
df -h /srv                                              # > 100 GiB after the build
# 2. the flag section in the train's profile template (backup kept)
T=~/.config/daimon-deploy/gateway/gateway.toml.in
cp $T $T.before-m5 && cat $ST/gateway-engine-flag.toml.in >> $T
# 3. release from master
python3 $DDIR/daimon_deploy.py gateway tag --push        # prints gateway-2026.12.DD.N
python3 $DDIR/daimon_deploy.py gateway build --tag gateway-2026.12.DD.N
python3 $DDIR/daimon_deploy.py gateway deploy --tag gateway-2026.12.DD.N --launch
python3 $DDIR/daimon_deploy.py gateway status            # canary verified, tag serving
# 4. every conversation on the old engine
R=/srv/development/debian/releases/daimon-gateway/current
$PKG/bin/daimon-engine-flag ~/.local/state/daimon-engine-flag/flag.sqlite owners   # []
# 5. the new-core package from master + feat/m5-test-move, then the services
git -C /srv/development/debian/worktrees/app-m5-test-move merge origin/master
(cd /srv/development/debian/worktrees/app-m5-test-move && CARGO_TARGET_DIR=/srv/development/debian/build/m5-target \
  cargo build --locked --release -p daimon-engine-flag -p daimon-continuity-bridge -p daimon-test-entry -p daimon-adapter-claude)
PKG=/srv/development/debian/releases/daimon-core/core-m5-<commit>   # bin/ + scripts/ copied from the build
RR=$(readlink -f $R)
sed "s|@PKG@|$PKG|g" $ST/entry.json.in > $ST/entry.json
sed "s|@PKG@|$PKG|g; s|@RELEASE@|$RR|g" $ST/plan.json.in > $ST/plan.json
TOKEN_FILE=$(sed -nE 's/^bot_token_file *= *"?([^"]*)"?/\1/p' $RR/teledaimon.toml)
systemd-run --user --unit=daimon-core-m5-relay python3 -I $PKG/scripts/telegram_relay.py \
  --token-file "$TOKEN_FILE" --listen 127.0.0.1:18796 --chat 160773344 --thread 472883 --log $ST/relay.log
systemd-run --user --unit=daimon-core-m5 $PKG/bin/daimon-test-entry $ST/entry.json
```

(`systemd-run --user` needs `XDG_RUNTIME_DIR=/run/user/1000` in a
non-login shell.)

## Move and roll back (StopTest only)

```sh
M=$PKG/scripts/m5_move.py; P=$ST/plan.json
python3 -I $M $P preflight
python3 -I $M $P r2
python3 -I $M $P say-new "M5 test: a first message on the new core"
python3 -I $M $P say-new "M5 test: what did I write in my first message?"
python3 -I $M $P control-new stop; python3 -I $M $P control-new resume
python3 -I $M $P r3
python3 -I $M $P say-old "M5 test: what did we talk about on the new core?"
python3 -I $M $P status
systemctl --user stop daimon-core-m5 daimon-core-m5-relay
```

1. `preflight`: owner `old` revision 0, no handover,
   old engine at rest, 0 losses, goal read present, new core healthy.
2. `r2`: begin → old engine at rest (no turn, no active goal) → `at-rest` →
   writer evidence (no console exists for the topic) → export with the goal
   read (`exported` with the bundle digest) → `positioned` → `to-core` →
   import (held, dormant) → verify against the bundle and against the old
   engine's human originals (each once, same outcome) → `flip` (owner `new`,
   revision 1) → `release`; the ledger is read before and after (every event
   receipted, none lost).
3. Live exchange on the new core (`say-new`, through its web entry, never
   Nicolás's Telegram): a first message; a second that needs the first;
   `control-new stop` shows `stopped`, `control-new resume` serves again.
4. `r3`: begin → hold on the new core → quiet under the hold →
   `yield-writer` for this handover → `end-writer` (evidence taken, the worker ended, no writer left) → at rest →
   export (`exported` with the core digest) → `positioned` → `to-old` →
   carried queued originals and never-sent instructions journaled for the old
   engine (`carry`, `carry_web`, `carry_instructions`) → `continuity
   import` into the live store (every carried row read back) → no original
   lost → `flip` (owner `old`, revision 2) → `release` → every ledger event receipted.
5. Live exchange on the old engine (`say-old`): one owner-socket input
   `#StopTest ...`, marked `deploy-canary` exactly as the deploy canary's
   input is, so it takes the selector route with no model turn in the general
   conversation and is never echoed to Telegram (StopTest is enrolled, and
   `#StopTest` routed there on 2026-12-08). Its delivery must be `verified`,
   answered by the old engine, remembering the exchange on the new core.
6. Close: owner `old` revision 2, two flips and no abort in `history`, the
   journal empty, `owners` names only StopTest, the old engine serves every
   other conversation as before. Stop the new core and the relay.

While StopTest is on the new core, nothing is routed to it through the old
engine (a `#StopTest` input or a session request): the test keeps its
ledger empty on purpose, so the move proves the tooling on one conversation
without creating cross-session obligations.

## Abort and roll back

- Any failed check in `r2` before the flip: the driver aborts; the
  conversation stays on the old engine; stop the new core.
- After the flip, any anomaly on the new core: `r3` at once.
- If R3 itself fails before its flip: the conversation stays on the new core;
  fix and run `r3` again. The Gateway is never rolled back to a release
  without `[engine_flag]` while an owner record names `new`: that release
  would serve StopTest beside the new core.
- A Gateway anomaly unrelated to StopTest: `daimon_deploy.py gateway rollback
  --launch` once StopTest is back on the old engine (or never moved).
- A crashed driver: `daimon-engine-flag STORE recover` aborts a handover that
  had not flipped and releases one that had.

## Gaps this test does not close

- The new core's only host is the test entry; it is not a production host
  (no Matrix, no attention module, no pool rotation, no identity prompt).
- The new core's Claude adapter uses one pool seat directly; the shared
  pool's rotation and quota rules do not apply to it yet.
- The ledger with events is not exercised on a live conversation by this
  test (StopTest has none); M4's journeys cover it.

## Results (2026-12-12, live on ITACA)

Fresh flag store (`~/.local/state/daimon-engine-flag/flag.sqlite`, created by
the Gateway at 14:16Z; no earlier rehearsal store reused). Gateway built from
master 99d3d06e (M4, #1535); new-core package
`core-m5-5cfc168d` built from master plus this branch. A scratch rehearsal on
the merged tree passed first.

**Deploy.** `gateway-2026.12.12.1` with `[engine_flag]`: drain quiet, serving
at 14:16:54Z, canary verified (after selection), watch ok, no protected unit
restarted. `owners` was `[]`; StopTest `old`, revision 0.

**Before.** Old store: StopTest turns 13111 and 13112 (both failed on
2026-12-08), instruction `d017b8e3` `retained_unsent`, `efdc513e`
`uncertain`. Flag: no owner record, no history, journal 0, ledger 0.

**R2 (14:29:34-38Z).** Ledger before: 0 obligations. Old engine at rest, no
console for the topic, export with the Claude goal read (digest
`4477cf46...`, 21 rows, 1 original, 2 instructions), import held, verify clean
(`retained_unsent` and `uncertain` kept), flip to `new` revision 1, release.
Ledger after: 0 events.

**On the new core (real Claude, `sdk` profile, native session
`aab0b295`).**
- The carried retained instruction ran once: "No terminé: el entorno bloqueó
  `sleep 122` ..." with its declaration `deferred`. The uncertain one was
  never replayed.
- Message 1 (remember the code word): "Got it, I'll remember the code word
  "lapacho"."
- Message 2 (which code word?): "lapacho".
- `stop`: "Stopped. Nothing more runs in this conversation until you resume
  it." (`stopped: true`); `resume`: served again: "resumed".
- The relay forwarded nothing to Telegram (no Telegram original arrived; one
  out-of-conversation test write refused).

**R3 (14:30:06-08Z).** Hold, quiet, `yield-writer`, `end-writer` (writer
`not_declared`), export (`sha256:7612a136...`), `to-old`: `carry` 0,
`carry_web` 0, `carry_instructions` 0; `continuity import` into the live
store ok, 26 rows; no original lost; flip to `old` revision 2, release.
Ledger after: 0 events, none undelivered. Old store now: turns 14623-14626
(the instruction and the three web messages, answers as above), instruction
`d017b8e3` `accepted`, `efdc513e` still `uncertain`, the three web inputs
`settled`. Flag history: 18 events, two flips, no abort.

**Live message on the old engine (`say-old`).** Routed to StopTest by the old
engine (instruction `8c5fefad`) and started as turn 14628, which failed
`topic_native_session_unavailable`. This is StopTest's own state from
before the move: turn 13112 failed with the same reason on 2026-12-08. The
old engine cannot resume the native session of its failed turn 13111, and the
imported turns are not its predecessors (no execution generation), so the
move neither caused nor fixed it. The input stays `retained_unsent`. The
old engine's answer after a round trip is therefore **not demonstrated** on
StopTest; it needs a conversation the old engine can serve.

**After.** `owners`: only StopTest, `old`, revision 2; no handover; journal 0;
ledger for StopTest 0. The ledger holds 23 open obligations the old engine
mirrored from session requests of 6 other conversations (none of StopTest).

**The flag is not kept.** With `[engine_flag]` the old engine actively mirrors
every open session request into the ledger and reconciles withdrawals in both
directions on every pass, for every conversation. That is not inert, so the
profile template was restored from its backup and
`gateway-2026.12.12.2` (same commit, no `[engine_flag]`) deployed: serving,
canary verified, watch ok. The m5 units are stopped.

### Findings of the live run

1. **Test-conversation choice.** StopTest's old-engine native session was
   already unusable, so the last step could not show an old-engine answer.
   The preflight should check that the old engine can serve the
   conversation (its last turn not failed with
   `topic_native_session_unavailable`).
2. **An internal answer in the human's web reply.** The new core ran the
   carried instruction and the first web message in one turn, and published
   the instruction's answer, with its `<daimon-result>` block, as part 0 of
   the reply to the web message. Its history turn on the way back carries the
   same text. An internal (session-request) answer must not reach a human
   surface.
3. **A deferred answer settles the instruction.** The helper declared
   `deferred`, the core counted the instruction answered, and `to-old` set
   it `accepted`. The old engine's own rule keeps a deferred instruction
   open.
4. **Timestamps of imported turns.** `to-old` writes `started_at` and
   `completed_at` as `@<seconds>`, not the old engine's RFC 3339 form.
5. **The flag is active, not inert.** See above: enabling it changes the old
   engine's work for every conversation (ledger mirroring), even with no
   owner record.

## Re-run on a conversation the old engine can serve (run 2026-12-12)

**Result: the round trip passed on "M5 Test" (160773344:477938).** The run
was 5fe23fbe-8376-4bb3-bf11-402b1fae8093, 22:25-22:59Z. W1 was `quebracho`
and W2 was `espinillo`. Visible replies:

| Engine | Step (role) | Visible reply |
|---|---|---|
| old | old-answer | "Hello, I'm here and ready to work in M5 Test." |
| old | teach-w1 | "OK, I'll keep "quebracho" in mind for the rest of this session." |
| new | ask-w1 | "quebracho" |
| new | teach-w2 | "OK, I'll remember "espinillo."" |
| new | stop, resume | each confirmed |
| old, after R3 | ask-w2 | "espinillo" |

- **Owner and flag store:**
  - The owner went old r0 → new r1 (R2, hv-1-1797116295426-1) → old r2 (R3, hv-2-1797116303557-10).
  - The flag history has 18 events: two complete handovers, no abort.
  - The journal is empty and no handover is open.
  - `owners` names only this topic.
  - The ledger has 0 obligations and 0 events. No table of the fresh store holds a row of another topic.
- **R2:** prepare-r2 registered 0 requests. The export has 37 rows and verify is clean: 2 originals, settled on both sides.
- **R3:**
  - It carried nothing (carry, carry_web and carry_instructions were all empty) and imported 39 rows.
  - The stay's history (2 turns) went to the old session as continuity seed e47bf4ea, origin `engine_history`.
  - The seed was delivered to turn 14783, which resumed the same native session (e6e11d59) as before R2 and answered W2.
  - The seed is marked consumed lazily, at the topic's next seed read.
- **close:** zero effects on other topics, zero Telegram posts, relay covered. The `[engine_flag]` section with this single opt-in was kept (gateway-2026.12.12.6).

**What the run showed:**
- *Claude account:* the topic's Claude session lives under the account the old engine selected (ai004), not under the templates' default. The goal read and the new core's adapter must use that config directory; preflight caught it, and nothing had moved yet.
- *Native session on the new core:* the new core answered in a new native session (1b633c28). It did not resume e6e11d59, and recalled W1 from the imported history.
- *Driver fix:* the first `say-old` ask-w2 read raced a revision change of its reply ("Presentation source revision changed") after the reply was visible. The driver now reads the page again and retries. A new `observe-old INSTRUCTION EXPECT ROLE` gives the verdict of an input already sent without sending anything. `say-old` records `say-old.sent` (run id, step, input UUID, text digest, expectation) before each send. `observe-old` accepts only an instruction whose source input is such a pending record of the current run with the same text, and the verdict closes the record. An instruction of an earlier run, or one already closed, is refused, and `close` refuses a run with a required input sent but left without a verdict (M5 exit review). The ask-w2 verdict above came from `observe-old`.
- *Deploy:* the first flagged deploy (gateway-2026.12.12.5) carried a mis-quoted topic key (`"'160773344:477938'"`). It was therefore inert for every topic, and owners stayed `[]`. The template was corrected and gateway-2026.12.12.6 deployed before R2.

M5's first stage is proven only when a conversation the old engine serves
makes the whole round trip with its context (SabioAstra, M5 review r1).
Prerequisite: PR #1539 on master (findings 2-5, read-only export with an
explicit `prepare-r2`, the native receiver's rule on R3, and C3 on the way
back: the turns the other engine served reach the old native session once,
as attributed history, before the next turn's input).

**Conversation.** A new, dedicated test topic "M5 Test" in the same chat,
created through the Gateway's own topic-creation route (owner creation,
`creation empty`, the `claude` worker profile, a fresh session, no imported
context). The route attributes the creation to one real human original
(`input_ref` and its topic); the topic is created when Nicolás asks for it.
Its selector is the stable `#tTHREAD`.

**Driver** (after M5 reviews r2, r3). Its verdicts are bound to what was sent:
`say-old` waits for the reply in the DaimonApp projection (`result.items` of
the owner socket's answer) linked to its instruction's request (the worker
result), exactly one, after its own turn completed, reads its full text with
`presentation part` when the page holds only a preview, and checks that the
original kept its text and is linked to its source input; `say-new` requires one answer turn
whose parts are exactly one published part per index from 0 to parts−1,
covering the original sent; both check the expected word on the visible text.
`control-new` requires the operation accepted and waits for its confirmed
state. `restore-check` requires the topic's restore exact and holding each
instruction its `say-old` steps routed there, with its literal text (digest)
and its link to the source input; each original (the input's UUID) is checked
in its own source conversation (the entry) by a read bounded to that UUID
(owning conversation, text, link to the instruction), so a loss elsewhere in
the entry (ITACA's entry, session 28, has 23 known M1 voice losses) does not
block the move. The recall roles (ask-w1, ask-w2) compare whole words after
folding case, accents and punctuation (ceibo77 never proves ceibo7). `close` is bound to
the run (`run.start`): both owner changes of the run (revisions r+1, r+2)
with their handovers released in the flag history, every stage's step
recorded and matched, the stay's originals in the old store, nothing of other
topics in the flag store, and a relay log (timestamped) that was listening
before the run began, logs a probe named by the run's id after every record
of the run, and shows zero posts in that window. The roles that check a word
(teach-w1, ask-w1, teach-w2, ask-w2) refuse to run without it, and close
requires each to have been checked against its word; `stage1` and `stage2`
validate W1 and W2 (single words, distinct) before their first step, run the
sequence and stop at the first failed step. `scripts/m5/test_m5_move.py`
runs `say-old`, `restore-check` and the close relay check against an
isolated Gateway in CI. The relay
forwards messages and drafts only.

**Sequence, with the review's checks** (W1, W2: two words chosen at run
time, never used before):

| Stage | Step (role) | Check |
|---|---|---|
| `stage1 W1` (no flag) | run start | old engine owns the topic at rest |
| | `say-old` (old-answer) | a real old-engine answer, visible in DaimonApp |
| | `say-old` teach W1 (teach-w1) | visible reply "OK" |
| deploy | the flag, opted in for this topic only | canary verified |
| `stage2 W1 W2` | `restore-check` | exact, with the originals sent in stage 1 |
| | `preflight` | servable; only this topic opted in |
| | `r2` | prepared, verify clean, owner `new` r+1 |
| | `say-new` ask W1 (ask-w1) | the new core recalls W1 |
| | `say-new` teach W2 (teach-w2) | visible reply "OK" |
| | `control-new stop`, `resume` | each accepted and confirmed |
| | `r3` | owner `old` r+2, the stay's history prepared for the old session |
| | `say-old` ask W2 (ask-w2) | the old engine recalls W2 (C3) |
| | `close` | bound to the run (above); only then stop the units |

**Commands** (CHAT=160773344; UPDATE and ORIGIN_TOPIC from the human's
request; THREAD from the creation result):

```sh
R=$(readlink -f /srv/development/debian/releases/daimon-gateway/current)
G="$R/daimon-gateway --control $R/gateway.toml"
$G creation empty '{"input_ref": UPDATE, "origin_topic": ORIGIN_TOPIC, "name": "M5 Test",
  "reason": "Dedicated test topic for the core M5 move and rollback", "empty_profile": {"harness": "claude"},
  "context_selectors": []}'
$G creation status-original UPDATE           # phase ready, topic THREAD
# plan.json / entry.json from the templates with KEY=CHAT:THREAD
M="python3 -I $PKG/scripts/m5_move.py $ST/plan.json"
# the relay first: its log must cover the whole run (close checks it)
systemd-run --user --unit=daimon-core-m5-relay --collect /usr/bin/python3 -I $PKG/scripts/telegram_relay.py \
  --token-file "$TOKEN_FILE" --listen 127.0.0.1:18796 --chat CHAT --thread THREAD --log $ST/relay.log
$M stage1 W1
# the flag, opted in for this topic only, on a fresh store
T=~/.config/daimon-deploy/gateway/gateway.toml.in; cp $T $T.before-m5-rerun
sed "s|@KEY@|CHAT:THREAD|" $ST/gateway-engine-flag.toml.in >> $T
python3 $DDIR/daimon_deploy.py gateway tag --push
python3 $DDIR/daimon_deploy.py gateway build --tag gateway-2026.12.DD.N
python3 $DDIR/daimon_deploy.py gateway deploy --tag gateway-2026.12.DD.N --launch   # canary verified, watch ok
# fill plan.json again from the template: @RELEASE@ is now the flagged release
# the new core (package from master with #1539 + this branch)
systemd-run --user --unit=daimon-core-m5 --collect $PKG/bin/daimon-test-entry $ST/entry.json
$M stage2 W1 W2 && systemctl --user stop daimon-core-m5 daimon-core-m5-relay
# the flag stays only if owners = [CHAT:THREAD] and nothing of other topics is in the store
# (close checks it); otherwise restore $T.before-m5-rerun and redeploy
```
