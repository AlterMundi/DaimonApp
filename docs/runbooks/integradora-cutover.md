# Runbook: the Integradora on the new core, the old Gateway as bridge (#1785)

Record cg-a3cbc7c0. Nothing in this runbook has been executed. Run it only
with CompAII and after the PR is merged into the serving line.

The old Gateway stays the process that receives Telegram, produces the
heartbeat and serves DaimonApp. The new core (`daimon-entry`) becomes the
**single writer** of the Integradora: it answers every original of the
conversation. The bridges in the Gateway apply to a conversation only while
the flag names `new` as its owner; with any other owner the Gateway behaves
exactly as before.

| Source | Before | With the flag on `new` |
|---|---|---|
| Telegram topic | old engine turn | journal, entry answers in the topic (existing) |
| Heartbeat batch of the owner conversation (`cfg.entry()`) | native turn on the general | journal item `heartbeat:{id}:{revision}` with the sources inlined; no native turn. Reviewed once the new core answered it; a batch a Stop dropped is offered again |
| `admit_tribu` (Matrix) | Interaction turn | journal item `tribu:{source_id}`; the answer goes to the topic |
| DaimonApp text (`input submit`) and voice | old engine turn | journal item `web:{id}` with a `web` return address; the answer is handed back through `gateway_answers` and shown and spoken as `integrator_answer`, receipt `native:{row}` |
| Web instruction routed to a new-core topic | cancelled | journal item with a `web` return; the answer comes back to the app with a `#Title:` prefix. The old row is settled (`cancelled` with `new_core_journal`), so queue recovery never admits it again |
| Telegram message the old general routes to a new-core topic (#1826) | cancelled | journal item with `route` (the routing topic, its title, the message); the topic answers it as the human's in its own topic, after a `→ Routed from #Title` post. The old row is settled the same way |
| The new-core general routes a human message (#1826) | (old `dispatch`) | the core's `route` tool: to a new-core topic, a journal item of that topic (as above); to an old-engine topic, a visible request standing on the human's message through the ledger (needs `ask_outside`); the general is told how it ended |
| The general's Gateway duties (`interaction_controller`) | dynamic tool of the live turn | the `gateway` MCP server (`daimon-gateway --new-core-mcp`), through the owner socket, for the Gateway's general while the flag names `new` |

Placeholders: `CHAT=160773344`, `THREAD=352477`, `KEY=$CHAT:$THREAD`,
`R=$(readlink -f /srv/development/debian/releases/daimon-gateway/current)`,
`G="$R/daimon-gateway --control $R/gateway.toml"`, `FLAG` (the flag store,
`[engine_flag] store`), `PKG`, `ST` as in
[core-rewrite-switch-on](core-rewrite-switch-on.md).

## 0. Preconditions

- The Gateway and `daimon-entry` are built from the same commit, which
  includes this PR. Both open the same `FLAG`: the Gateway creates
  `gateway_answers` there at start, the entry writes it.
- `df -BG /srv` shows at least 100 GB free after the build.
- `[engine_flag]` of `$R/gateway.toml` names `store = "$FLAG"` and opts the
  topic in: `topics = ["$KEY"]`.
- The heartbeat owner conversation is the Integradora: `cfg.entry()` names
  `$KEY`. Otherwise the heartbeat bridge does not engage (the batch belongs to
  another conversation).
- No other writer of the Integradora's native session is left: no Codex
  console attached, no Claude Code Mode route for the general
  (`general_harness`) active.

## 1. Package and entry configuration

Package as in [core-rewrite-switch-on §1](core-rewrite-switch-on.md#1-package).
Write `$ST/entry.json` as in its §4 with these differences:

- `"conversation": {"id": "$KEY", "name": "Integradora", "harness": "claude"}`.
  No `seed_file` when the conversation is moved by R2 (step 3a): its history
  comes in the bundle.
- For step 3a: `"handover": {"bundle": "$WORK/base.json.gz"}`, the old
  engine's M1 bundle of step 3a.4. Read only during a held start; leave it
  in place until step 5 passed.
- `"role": {"name": "general"}`: the general's duties (the packaged
  `adapters/roles/general.md`, or `"duties": FILE` of the owner) are given
  with the standing identity at every native start. `/v1/health` shows
  `role`.
- `adapter.mcp_servers`: a 0600 file with at least `matrix_chat`
  (`messaging_reply`, `messaging_send`, `messaging_inbox`, the heartbeat
  policy names only these), `dmk` and `daimon_drive`, carried from the
  general's Codex profile (`topic_harness_migration.py parity`), and the
  Gateway's duties:

  ```json
  {"name": "gateway", "command": "$R/daimon-gateway",
   "custody": {"kind": "gateway_controller", "config": "$R/gateway.toml", "chat_id": $CHAT}}
  ```

  The kit writes `--new-core-mcp CONFIG $KEY` itself (the conversation's own
  topic); the Gateway serves it only for `cfg.entry()` while the flag names
  `new`. `/v1/health` `mcp_servers` shows it `configured`.
- The relay (`telegram_relay.py`) for `--thread $THREAD`.
- Do not start the unit yet.

## 2. Quiet the old engine

```sh
$G heartbeat pause                        # no new batch while the owner changes
$G heartbeat status                       # note the generation GEN *now*; pending false, else wait
```

Take `GEN` only after the pause: the pause itself advances the generation,
and `resume` refuses the one read before it.

- No native turn running and no active goal on the general
  (`topic_harness_migration.py entry-readiness` on the general's session).
- Uncertain originals of the general are settled by evidence, never replayed.

## 3. Change the owner (one writer from this instant)

The topic has old-engine history, so `assign` is refused for it by design
(`assign` only names the owner of a conversation that engine created).

**3a. The Integradora keeps its history (default).** The R2 procedure of
[R2: move a conversation](core-move-conversation.md) for `$KEY` to `new`,
with the entry as the incoming engine. The driver takes the old engine's
steps; the entry takes the new core's (import, verify, flip, release) by
itself, from the flag (a *held start*, docs/core-rewrite-entry.md,
"Handover"). `WORK` is a new 0700 directory on the build storage.

1. Begin: `$PKG/bin/daimon-engine-flag "$FLAG" begin $KEY new 600000`; note
   `ID`. From here every ingress of the Integradora is journaled.
2. The old engine at rest: no native turn running and no active goal on
   the general (step 2 above). Then `at-rest ID` (refused while a direct
   admission or a reserved item is unsettled: wait and retry).
3. External writer: `writer ID not-declared` (no console attached,
   precondition), else the evidence, else `writer ID none` (aborts).
4. Export (R2 step 5, the old engine's profile):

   ```sh
   $R/daimon-gateway continuity prepare-r2 --config $R/gateway.toml --topic $KEY
   $R/daimon-gateway continuity export --config $R/gateway.toml --topic $KEY \
     --out $WORK/base.json.gz --native-goals $WORK/native-goals.json
   $PKG/bin/daimon-engine-flag "$FLAG" exported ID "$(zcat $WORK/base.json.gz | jq -r .sha256)"
   $PKG/bin/daimon-engine-flag "$FLAG" positioned ID
   ```

5. Start the entry (held: it serves nothing, writes no ready file and
   opens no status port until the flag names it the owner):

   ```sh
   systemd-run --user --unit=daimon-integradora-relay --collect /usr/bin/python3 -I $PKG/scripts/telegram_relay.py ...
   systemd-run --user --unit=daimon-integradora --collect -p Restart=on-failure -p KillMode=process $PKG/bin/daimon-entry $ST/entry.json
   ```

   It checks that `handover.bundle` is the bundle the flag recorded at
   `exported` (digest) and intact, translates it for `claude`, keeps the
   translation as `$ST/handover/ID.core.json`, imports it held, verifies it
   against the bundle, flips and releases, then serves. Its log names each
   step (`held under handover ID at ...`).
6. Check: `daimon-engine-flag "$FLAG" owner $KEY` is `new` at revision +1;
   `handover $KEY` is `null`; `history $KEY` ends `imported, verified,
   flipped, released`; `/v1/observe` has the Integradora's earlier originals
   settled and answers what was journaled during the handover, once, in the
   topic.

The order of 1-5 may differ: the entry may be started at any point after 1
and holds until `positioned`. Every step is resumable. If the entry dies
during the import, start it again (`Restart=on-failure` does): it continues
from the step the flag recorded (the import replaces its copy, the verify
only reads). A driver that died runs `recover`, which aborts a handover that
had not flipped (then: §6, before the flip) and releases one that had (the
entry then completes and serves).

What carries over: originals with their outcomes, history, goal,
consultations, stop and workspace path. The general's Codex thread is carried
archived, read-only (a native session of another engine and harness is not
resumed); the new Claude session starts from the continuity seed built from
the conversation's latest turns, given once.

**3b. A fresh topic (the 2026-12-05 decision of
[general-conversation-cutover](../general-conversation-cutover.md)).** Create the
topic, set `THREAD` to it, check the old store has no turn for it, then:

```sh
$PKG/bin/daimon-engine-flag "$FLAG" assign $KEY new
$PKG/bin/daimon-engine-flag "$FLAG" owner $KEY      # new
```

Point `cfg.entry()` at the new topic in the Gateway config (one restart of
the Gateway: the operator's step, not a deploy by this runbook), then start
the entry with `seed_file` set.

The fresh topic has no native thread on the old engine, and never gets one.
The Gateway's heartbeat and its recovery run for it anyway while the flag
names `new` (they skip the native-thread gate only then), so nothing else is
needed for the heartbeat. Its pause and resume are of the new topic's
generation: after the restart, `pause`, read `GEN` from `status`, configure
the lanes (the same contracts the general had), and resume with that `GEN`.
Answers for the app from that topic have no native thread to be shown on:
each becomes a visible notice, and a file with it is said there to be not
shown (its delivery ends; nothing waits for a thread).

## 4. Resume the heartbeat

```sh
$G heartbeat resume GEN
```

From now on each non-empty batch is journaled. The lane stays `pending` from
the journal item until the new core settled its original (backpressure: one
batch at a time, also while the conversation is stopped with the batch
queued). The entry records each heartbeat original's fate in the flag store
(`journal_outcomes`):

- `reviewed`: answered. The Gateway writes the review once, on the next
  maintenance tick.
- `unreviewed`: worked on or exposed, but without an answer (uncertain,
  reconciliation after a quota stop, unanswered, resolved by a person). The
  batch is settled `accepted_terminal_unreviewed` with no reviewed revision,
  and its sources are fenced: nothing that may have had effects is offered
  again.
- `dropped`: a Stop interrupted its turn. The batch is settled
  `attention_interrupted` without fencing its sources, so the next check
  offers them again.

While the flag cannot be read the Gateway produces no new batch: a batch
journaled before a crash is found by its key first, never offered again
under another id.

## 5. Verify

```sh
sqlite3 -readonly "$FLAG" "SELECT seq, dedup, taken_by, applied FROM journal WHERE conversation='$KEY' ORDER BY seq DESC LIMIT 10"
sqlite3 -readonly "$FLAG" "SELECT id, surface, destination, receipt FROM gateway_answers ORDER BY at DESC LIMIT 10"
sqlite3 -readonly "$FLAG" "SELECT dedup, outcome FROM journal_outcomes WHERE conversation='$KEY' ORDER BY at DESC LIMIT 10"
$G new-core controller '{"conversation":"'$KEY'","operation":"capabilities"}'   # the general's duties
$G heartbeat status                                  # pending false between batches
curl -s http://127.0.0.1:18798/v1/observe            # conversation, deliveries published
```

1. **Telegram.** The human writes in the topic; the entry answers once, in
   the topic.
2. **Heartbeat.** After the next batch: a journal item `heartbeat:...`
   applied; in the entry an original authored by `module/heartbeat`; its
   answer in the topic; no new old-engine turn on the general
   (`turns` of the general's session unchanged); the return reaches
   `accepted_terminal_reviewed`.
3. **DaimonApp.** A text and a voice note from the app: journal items
   `web:...`; the answer appears in the app as the Integradora's answer and
   is spoken; `gateway_answers.receipt` is `native:...`. Nothing is posted
   in Telegram for these.
4. **Tribe.** A Matrix message admitted by `admit_tribu`: journal item
   `tribu:...`; the answer (with the replies the model sent through
   `matrix_chat`) is posted in the topic.

A delivery the Gateway could not show is tried again after a growing wait
(from one second to five minutes; `gateway_answers.tries`, `failure`), behind
the ones that are due, so it never holds back other answers. After 16
failures it ends with an explicit `unshown:` receipt and an error in the
Gateway's log. An entry restart hands again a Web delivery left `sending`.

5. **App controls.** From the app, `/stop`, then `/resume`, then a message:
   journal items Control `stop`, Control `resume`, then the message, which is
   answered. With another new-core session selected, `/interrupt` journals
   that session's Stop, not the general's. A message with a file reaches the
   core with its file (`observe`: the original's attachments).

## 6. Rollback

**Before the flip** (step 3a not finished, the entry held or dead mid-import):

```sh
$PKG/bin/daimon-engine-flag "$FLAG" abort ID 'rollback by the operator'
```

The owner stays `old` (revision unchanged); the old engine takes what was
journaled during the handover and answers it. The held entry ends by itself
(exit 0, `not serving $KEY` in its log); its copy stays dormant in `$ST` and
is replaced by a later import. Resume the heartbeat (step 4) with the
generation read after the pause. A restarted entry refuses to start while the
flag names `old` and no handover is open.

**Routed messages (#1826).** A topic that holds an unapplied item only the
new engine reads (`daimon_engine_flag::NEW_ONLY`: a core route item, the old
Gateway's Telegram route item or its app instruction) cannot begin a move to
the old engine (`RoutesPending`): let the new core apply it, or reconcile it
by hand, first. To roll the routing feature back: turn route creation off
while the capable general still settles its routes, reconcile `requested`
and `handing` routes (`/v1/observe` `routes`), both Gateway formats, the core
journal items and the consultations, then replace the producers (general
entries, Gateway) and downgrade the target readers last.

**After the flip** there is no move back: the migration is one-way
(Nicolás, 2026-12-13) and the entry offers no R3. Recovery is a forward fix
on the new core: stop the conversation (`/stop` in the topic) if it must not
act, fix the entry, its configuration or the core, restart the entry unit
(it resumes the same conversation and native session) and `/resume`. The
heartbeat can be paused meanwhile (step 2) and resumed after (step 4).

Stopping the entry is not a rollback: with the flag on `new` the Gateway
keeps journaling, and items wait for the entry (no loss, no answer) until it
is back.

## Known limits

- DaimonApp exchanges are not echoed to Telegram.
- Of the old general's controller catalog, the new core is served the
  model-free operations (heartbeat control and sources, Matrix responses and
  requests, workflows, attention returns, `goal_inspect`, coordination graph,
  status/inspect of private projection and alerts repair). The core's own
  tools stand for `session_request` (`consult`), `create` (`create_topic`)
  and this conversation's goal, and `route` (#1826) for `dispatch`.
  Operations that need a human original of the
  old engine (`workflow_declare`, `goal_prepare/decide/execute`,
  questions, pending routes, human tasks) and a private projection or alerts repair
  `run` (it needs an execution of the old engine) are refused with that
  reason (#1778).
- A heartbeat original the core never takes (a refused journal item) leaves
  its batch held: the lane waits. Inspect `journal_outcomes` and the entry's
  log.

- A file of a new-core answer is retained for the app only where
  `interaction.artifact_store` is configured; without it the answer says the
  file is not shown here.

Closed since the first version of this runbook: a duplicate heartbeat item
after a Gateway crash (the batch is recognized by its key in the flag before
it can be offered under another id; the flag and the core refuse a repeated
key); a batch dropped by a Stop yet reviewed; a routed web instruction left
`Queued` in the old store. SabioAstra round 3 (#1797): a delivery is named by
its producing conversation in `gateway_answers` and in the Gateway's store,
and the same id with other content is a conflict, left uncertain, never
acknowledged; a typed stop in the app (`/interrupt`, `/stop`, a stop phrase)
is journaled as the conversation's Stop, and a reply that selects a session
goes to that session; originals for different destinations (app, Telegram)
never share a turn or a steer; a delivery left `sending` by a crash is handed
again until it is, and a file travels as its bytes (staged beside the flag
store, retained in the artifact store); a heartbeat batch is reviewed only
once the core answered it. SabioAstra round 4 (#1797): a
typed Stop or Resume goes to the session it selects, resolved before its
owner, and the app resumes on its own; a goal continuation takes its
destination from its first steered original; an app original's files and
selected picture reach the core as files, and a spoken interruption or
selecting reply is resolved before the transcript is journaled; a file with
no thread to carry it ends with a notice, and failing answers never block
others; only an answer is a heartbeat review (uncertain, reconciliation and
unanswered stay unreviewed, fenced, never repeated), and no batch is
produced while the flag cannot be read; `GEN` is taken after the pause; a
fresh topic needs no native thread for its heartbeat. SabioAstra round 6 (#1797): a
control whose selection names no single conversation changes none and the
person is told; a spoken interruption interrupts only the new core's turn
that ran when the person spoke (no Stop, no Resume), and the request after it
is never steered into that turn and gets the next one; a delivery the Gateway
received is held by the entry until its publication is recorded, so a failed
record never leaves it `sending`.
