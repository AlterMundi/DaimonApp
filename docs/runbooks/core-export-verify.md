# R1: export and verify a conversation (core rewrite, M1)

This is the only supported way to export and verify a conversation's
continuity state ([core-spec](../core-spec.md) §2, §5.1 R1). It reads a
snapshot of the Gateway store and never writes the live store, starts the
Gateway or calls the owner socket.

## What it checks

`continuity export` writes one conversation's C1-C12 state as one compressed,
self-checking bundle (gzip JSON, digests per table, per file and for the whole
bundle):

- the carried rows of every table the conversation owns (history, originals
  with receipts and attachments, voice originals with their attributed
  transcripts, goals with pause and spend, pending consultations, native
  session references, surface addresses, reachability, published links,
  project, revision, checkpoint and its evidence, workspace, stop records);
- the bytes of every original file the rows refer to (`<store>.files`) and of
  each retained voice clip (`<store>.voice`);
- an engine-neutral view (`contract`) of the same state: originals with an
  outcome (settled, held, in_flight, retained_unsent, uncertain, refused,
  interrupted), history digest, goals, consultations, project revision,
  workspace path and Git heads, stop operations;
- `losses`: contractual items the store refers to but does not hold. Two
  examples are a missing attachment and a voice capture whose clip is missing
  without an attributed transcript. Any loss stops the move of **that**
  conversation (§2);
- `absent`: items deliberately not kept, each with the rule that allows it:
  - a voice clip retired after its attributed transcript was committed (the
    engine's own retirement rule);
  - a preserved clip found in the media-retention archive under its digest
    (`--media-archive DIR`);
  - a clip that was already missing when somebody measured it, before the move,
    by an exact list of captures and digests with its date
    (`--already-missing FILE`); it says `missing_since_before`, and a clip that
    is missing and is not in the list is a loss;
  - artifact bytes, which live in the configured artifact store and are
    carried as links and digests;
- `inconclusive`: reads that failed for another reason than a missing file,
  and preserved clips whose archive was not given. These make `verify` fail as
  inconclusive; they are never counted as absences or passes;
- `rebuildable`: row counts of caches and projections that are not carried
  (status cards, the integrator stream, failure observations). This is the
  proportional loss of §2, named in the report.

Every store table is classified in `src/continuity.rs` (`RULES`) as
carried, rebuildable or global. An unclassified table stops the export.

Every `bot_state` family is classified too (`BOT_STATE`). A key is selected
for a conversation only through the identifier its writer puts in the key:

- local turn ids, update ids, instruction ids, the conversation's native
  sessions or its workspace migrations and stop operations;
- the exact `chat:thread` address;
- `human:session`;
- a scoped maintenance plan whose entry or targets name the conversation.

A family that is not owned by one conversation is global, and a family the
engine clears at start is ephemeral. A key of an unclassified family stops the
export. A test covers two chats with the same topic number, the general topic
`0`, and turn ids that differ from the topic numbers; each bundle contains
exactly its own state.

**Native session and goals.**
- `contract.native.effective` is the native session the conversation's
  latest turn with a native receipt ran on, with that turn's harness. The
  recorded Codex thread and selected harness are kept beside it. Any
  disagreement is listed in `native.discrepancies`; M0 holds such a
  conversation before it moves.
- A native goal lives in the harness. It is read through the adapter's goal
  read and passed to export as `--native-goals FILE` (by native session).
- Without that read, the goal is `unknown`, never "no goal".
- `verify` reads the destination's native goals independently, through the
  destination adapter's own read (`--destination-goals FILE`, same shape as
  `--native-goals`), never from the bundle. A goal is `verified` only when
  both sides were read and status, pause, objective digest, budget,
  accounting (tokens and time used) and the store's goal attribution
  evidence are equal; `mismatched` when both were
  read and any of them differs; `unverified` when either side was not read.
- The report keeps two verdicts apart: `store_restored_exactly` (rows,
  originals, files, workspace, seeds) and `native_goals` (verified,
  unverified, mismatched). `ok` is true only when both hold. A mismatched
  goal always fails. An unverified goal fails unless the caller passes
  `--store-only`, which accepts the store verdict alone and still prints the
  unverified goals.
- Pending continuity seeds are carried and compared.

`continuity verify` checks a bundle against a store:

- the bundle is intact and has no recorded loss;
- every carried row is present and unchanged, and no original is lost or
  duplicated;
- the surface address, effective native session, continuity seeds, goals and
  files are the same;
- the workspace path, and the Git revision of the folder and of its
  checkouts, are the same.

Rows the store accepted after the export are reported as newer; with
`--exact` they fail. A failed read makes the result inconclusive, which is a
failure.

`continuity check` runs R1 for a whole store: export, exact verify, restore
and exact verify of the restore for every conversation, one at a time. It
reports `store_restored_exactly` when `expected = exported =
store_verified_exactly = store_restored_and_verified_exactly`, and
`native_goals_verified` with the counts of verified, unverified and
mismatched native goals; it accepts the same `--destination-goals` and
`--store-only`. `export --all` also
writes one bundle at a time. It exits non-zero when any conversation has a
loss or is inconclusive, after printing the report and keeping the sound
bundles.

`continuity restore` writes a bundle into an empty directory as a scratch
store created by this engine, then verifies it exactly. It is the isolated
restore check. The comparison with an expected result built from the test's
originals is the test `continuity::tests` (§2, review B5): it is run in CI,
not per move.

## Procedure

Use the binary of the release in use (`daimon-gateway`; in CI and test
fixtures the same binary is `telecodex`). `CFG` is that release's
`gateway.toml`; only its `db_path` is read. `WORK` is a new directory on the
build storage, owned by the operator and not shared.

1. **Storage floor.** Every write refuses to leave less than `--floor-gb` free
   (default 100 GiB, the build-storage floor on /srv). Check first:
   `df -h /srv`. A snapshot is about the size of the store plus its WAL; a
   bundle is the conversation's rows and files, compressed.
2. **Snapshot** (read-only connection, `VACUUM INTO`; the source path is
   recorded beside the snapshot so files are read from the live sidecar
   folders):

   ```sh
   daimon-gateway continuity snapshot --config CFG --out WORK/snapshot.sqlite3
   ```

3. **Export** one conversation, or every conversation of the body:

   ```sh
   daimon-gateway continuity export --store WORK/snapshot.sqlite3 --topic CHAT:THREAD --out WORK/conversation.continuity.json.gz
   daimon-gateway continuity export --store WORK/snapshot.sqlite3 --all --out WORK/bundles
   ```

   The report prints counts only. `ok` is false when any conversation has a
   contractual loss; `conversations_with_losses` names how many.
4. **Verify** against the owning engine (a round trip on the same snapshot):

   ```sh
   daimon-gateway continuity verify WORK/conversation.continuity.json.gz --store WORK/snapshot.sqlite3 --exact --destination-goals WORK/destination-goals.json
   ```

   Without the destination adapter's goal read, add `--store-only` and record
   the native goals as not verified.

5. **Isolated restore** into an empty directory:

   ```sh
   daimon-gateway continuity restore WORK/conversation.continuity.json.gz --into WORK/restored
   ```

6. **Record one line** in the move record (counts only, no message text, ids
   or account details):

   ```text
   YYYY-MM-DD body session=N verify=ok|failed rows=N originals=N files=N losses=N rebuildable_not_carried=N absent=N
   ```

   A failed verify or any loss stops that conversation's move until the item
   is recovered; other conversations go on. A rebuildable table is never a
   failure; it is named in the report.
7. **Clean up** `WORK` (snapshot, bundles, restored stores) once the line is
   recorded (§6.7).

The exit status is the verdict: `verify` and `restore` exit non-zero when the
check fails, and print the failures.

## Journeys (M1 gate, §2.1)

### Common close at the end of every journey run

Every journey that leaves a store ends with
`continuity_observation.round_trip` (`tests/continuity_observation.py`):
`Journey.continuity_round_trip` is on by default for every journey built on
`tests/questions_io.py`. The ingress probes (`ingress_io.py`) and the
parity soak call the same close explicitly. The steps:

1. snapshot the journey store;
2. export every conversation, verify it exactly and restore it into an empty
   store that also verifies exactly;
3. read every conversation back from its **restored** store;
4. compare with what the fixture handed to Gateway, by (chat, thread,
   original). The fake Bot API records each update Gateway fetched. The
   test web clients register each original the receiver accepted, with the
   conversation the client selected: the one whose binding it read in a
   presentation reply (`entry_binding`), else the fixture's configured
   `[interaction]` entry. An explicit `target` does not loosen it; an
   original without a known conversation fails the close. The clients are
   the in-process dashboard Provider
   through `dashboard.provider.control`, and the owner CLI through
   `Journey.web_control`. Every expected conversation must exist, and each
   original must be found once, in its own conversation and nowhere else.

A journey whose receiver ran must leave its store: a missing `state.sqlite`
fails the close. Journeys verify with `--store-only`: they have no
destination adapter, so their native goals are reported, not verified.

`tests/continuity_observation_test.py` (run in CI) makes the negative cases
fail: an expected topic missing after restore, an original found once in the
wrong topic, a web original lost or duplicated, and, through
`Journey.close` itself, a lost store and an omitted web-only conversation. A conversation the fixture itself deletes with raw
SQL (`observer_io.py`, `conversation_requests_http_io.py`) is declared
with `continuity_removed`.

Not closed, because they leave no Gateway store:
- the unittest-only scripts `activity_io.py`, `model_migration_io.py`,
  `topic_harness_migration_io.py`, `fleet_body_check_io.py`,
  `integrator_claude_qualification_io.py`,
  `daimon_boot_qualification_io.py`, `session_brief_io.py`,
  `resident_worker_io.py` and `worker_release_selection_io.py`;
- the static identity checks (`standing_identity_parity_io.py`,
  `standing_identity_render_io.py`, `harness_identity_appendix.py static`).

The journeys' stores are the first export/verify fixtures. The parity soak
reports the same check as `continuity` in its report and fails when it fails.

### Class cases (rule 5) and review cases added in M1

| Journey | Case | Script, function or step | Result on the old engine |
|---|---|---|---|
| J1 | The acknowledgement of the last published part is lost, then Gateway restarts. The delivery stays uncertain, no part is repeated, the turn is not rerun and the topic serves again | `original_delivery_io.py`, "last part unconfirmed across a restart" | passes |
| J3 | The acknowledgement of a steer (a file) is lost, then Gateway restarts. The original stays uncertain: it is not offered again, not replayed as a turn and not dropped | `media_steer_io.py`, mode `uncertain` | passes |
| J4 | Consultation Codex → Claude with the return after the caller's turn closed; one consulted run, one return, one answer on the human original's web surface | `consultation_directions_io.py`, `codex_to_claude` | passes |
| J4 | Consultation Claude → Codex, same outcome | `consultation_directions_io.py`, `claude_to_codex` | passes |
| J4, F14(b) | A late packet that carries only web originals is answered once in the web conversation, never as a Telegram reply in the topic | `late_originals_io.py`, step 4 | passes |
| J5/J7 | Sequence: goal ready to continue, a human correction, the human pauses, a stale native continuation arrives late, Gateway restarts. The pause holds, no continuation reaches the human or starts, and the correction is answered once | `stopping_io.py`, `combined_goal_pause_sequence` (Codex native goal) | passes |
| J6, F10 | A heartbeat return to the Claude-served general is refused before any native write. It keeps its `retained_unsent` receipt (no relabel to uncertain). A return left labelled uncertain, the state #1510 found in production, is seeded here and settled back by the owner's pause and resume. The next attempt delivers it once, and a later batch is delivered too: attention is not stuck | `claude_general_attention_io.py` (new: Claude-general heartbeat fixture whose worker makes the controller calls) | passes |
| J8, F9 | A workspace migration of the Claude-served general names Claude and is refused before any change; the conversation keeps its workspace | `workspace_settle_io.py`, last step | passes |
| J9, F11 | The Matrix host stalls on the body-status call at turn start. The turn starts after the host's deadline and answers with the last authenticated body | `original_delivery_io.py`, "stalled Matrix host" | passes |
| J12 | Claude's quota runs out after the original was accepted and work was seen. The original stays on Claude and its session, no other provider is called, no fallback is recorded, and it is not resubmitted as a first attempt. The receipt of that same attempt (bundle `contract.attempts`) keeps its native session, the account scope the worker reported and the exact usage the worker emitted | `provider_quota_io.py`, "Claude limited after acceptance" | passes |
| J5/J7, Claude hook | A native `/goal` runs on a Claude-served topic. The human sends `/goal pause`, and the continuation the stop hook had already started arrives after the pause. Target: the pause holds and no continuation reaches the human | `stopping_io.py`, `claude_hook_late_continuation` (synthetic worker) | **known failure (F6, review B4)**: the late continuation reaches the human; the old engine has no pause it enforces on a Claude native goal. The new engine must pass this case (A.3 goal rule, A.4) |


### Assertions moved to engine-neutral observation (rule 3)

| Journey | Before | Now |
|---|---|---|
| J7 `stopping_io.py` | `incoming_updates.status == 'stop_held'` | bundle outcome `held` |
| J7 | `count(stop_operations) == 0` | no stop operation in either conversation's bundle |
| J7 | global admission epoch unchanged (`bot_state`) | dropped: it observes the global Stop epoch, a mechanism of class F4; the outcome (no stop, both turns still running, no interrupt) is still asserted |
| J3 `media_steer_io.py` | `count(turns)` over the store | the topic's turns in its bundle |
| J3 | `incoming_updates.status` `undetermined` / `started` | bundle outcome `uncertain` / `in_flight` |
| J4 `routed_native_returns_io.py`, `workflow_native_returns_io.py`, `handoff_direct_work_io.py`, `consultation_directions_io.py` | `conversation_inputs.phase == 'accepted'` | bundle outcome `settled` of `conversation:<id>` |
| J4 | `sessions.busy == 0` | bundle `native.running` is false |
| J4 | `count(conversation_inputs) == 1` and `count(incoming_updates)` unchanged | the only new original in every bundle is the human's web original (nothing fabricated) |
| J4 | `sessions.codex_thread_id` (fixture plumbing) | bundle `native.effective.session` |
| J4 `session_requests_io.py` | `interaction_instructions.phase` (`accepted`, `queued`, `retained_unsent`, `cancelled`) | bundle `work` outcome (`settled`, `in_flight`, `retained_unsent`, `cancelled`) |
| J4 `session_requests_io.py` | `interaction_session_requests.phase` (`requested`, `returned`, `withdrawn`) | bundle consultation state (`pending`, `returned`, `withdrawn`) |
| J4 `session_requests_io.py` | `count(interaction_results WHERE body=…)` | bundle `results`, by body digest |

### Old-store reads that remain

Most remaining reads are of the old engine's consultation, routing, workflow
and delivery records. They count as **mechanism** reads: their engine-neutral
forms are the A.3 *Consultation* and *Delivery* objects, which M2 defines and
which the test entry will expose. Each file's reads are rewritten against the
test entry before the M2 gate runs that journey on the new engine. A read is
instead dropped with its mechanism if M0 gives that mechanism a *drop* verdict
(#1529).

| Script | Reads | Tables read |
|---|---:|---|
| `session_requests_io.py` (J4) | 33 (from 61) | public deliveries and delivery parts (projection receipts, 8), sessions and turns used as fixture synchronization (9), direct parents and native messages (5), fixture seeding with raw SQL (4), the rest diagnostics |
| `workflow_native_returns_io.py` (J4) | 12 | workflows 5, native collections 4, turns 2 (diagnostics) |
| `routed_native_returns_io.py` (J4) | 9 | human interactions 4, deliveries 3, workflows 2 |
| `handoff_direct_work_io.py` (J4) | 6 | publications, session requests, instructions, handoff clarifications and acknowledgements |
| `late_originals_io.py` (J1/J4) | 8 | fixture seeding of the activation time 1; diagnostics 6 |
| `original_delivery_io.py` (J1) | 7 | instruction lookup 1; diagnostics and the human-message count 6 |
| `ingress_io.py` (J1/J3) | 6 | sessions and turns (steer binding) |
| `stopping_io.py` (J7) | 6 | fixture seeding of retained global Stop operations, a mechanism of class F4 |
| `conversation_live_response_http_io.py` (J3) | 8 | native messages 3, sessions 2, inputs 2, deliveries 1 |
| `CanonicalRouting.instructions` (shared helper) | 1 | instructions (routing fixture) |

## CI (rule 6)

The journeys run on every pull request to the core, an adapter or a module:

- a change to the Matrix operator alone now runs the text journeys beside
  matrix-host;
- the activity job, which carries J8 (`topic_harness_migration_io.py`) and
  J13 (`activity_io.py`), runs whenever the text journeys run;
- `tests/ci_matrix_host_scope.py` checks both.

Making every job unconditional, crate by crate, belongs to the engineering
standard in CI (§7), from M2.

## Known limits

- Artifact bytes are carried as links and digests only; they live in the
  configured artifact store, outside the Gateway store.
- Global `bot_state` families (Stop epoch, bot identity, chat-wide forum
  state, digest-keyed projection cursors) stay with the body, not with one
  conversation.
- A native goal's state is `unknown` unless the adapter's goal read is
  supplied, at the origin (`--native-goals`) and at the destination
  (`--destination-goals`). Reading it from a live harness is the owner's
  operation, not R1's; without both reads the native goal is not verified.
  For Codex the read is the app-server's `thread/goal/get` (read-only),
  through `codex app-server proxy` (WebSocket frames over the daemon
  socket), taken once before export and once after restore. For Claude the
  read is `adapters/claude/goal-read.py` (read-only): the session
  transcript's main-thread `goal_status` records (set, evaluated, met,
  cleared, failed) and the session's own hold (`own-goal.json`, paused).
  Whether a hold still applies is the hook's own rule (`hold_current` in
  `human-waiting-hook.py`), so the hook and the read never disagree; the
  read never removes or rewrites the hold. The console state directory is
  found by its `native-session`; an active goal whose console state cannot
  be located is unknown. It reports "no goal" only from a complete
  transcript attributed to the session with no goal record; a missing,
  partial or foreign transcript is unknown.
- An adapter read is an observation only when it matches the adapter's
  contract: `{"goal": null}` is "no goal"; a goal needs a recognised
  status, an objective and its accounting fields (Codex: its own thread,
  tokens and time used; Claude: the transcript read). Anything else, an
  empty object included, is unknown, so it can never verify.
- The voice folder is searched by digest for a clip kept under another
  name. A folder or file that could not be read makes that clip
  inconclusive, never absent.
- Web originals submitted by journey clients that bypass both registered
  clients (a raw socket frame) are not registered; such journeys still
  require every conversation in the store to round-trip.
- The restore target is this engine's schema. Restoring into the new engine is
  M4 (R2, R3).
