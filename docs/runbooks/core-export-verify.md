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
- `losses`: contractual items the store refers to but does not hold (a missing
  attachment). Any loss stops the move of **that** conversation (§2);
- `absent`: items deliberately not kept (a voice clip retired after its
  transcript was committed; artifact bytes, which live in the configured
  artifact store and are carried as links and digests);
- `rebuildable`: row counts of caches and projections that are not carried
  (status cards, the integrator stream, failure observations). This is the
  proportional loss of §2, named in the report.

Every store table is classified in `src/continuity.rs` (`RULES`) as
carried, rebuildable or global. An unclassified table stops the export.

`continuity verify` checks a bundle against a store: the bundle is intact, no
recorded loss, every carried row is present and unchanged, no original is lost
or duplicated, and the surface address, native session, workspace and files are
the same. Rows the store accepted after the export are reported as newer; with
`--exact` they fail.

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
   daimon-gateway continuity verify WORK/conversation.continuity.json.gz --store WORK/snapshot.sqlite3 --exact
   ```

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

### Round trip at the end of every run

J1-J4 and J7 end every run with `continuity_observation.round_trip`
(`tests/continuity_observation.py`):

1. snapshot the journey store;
2. export every conversation, verify it exactly and restore it into an empty
   store that also verifies exactly;
3. check that each Telegram original the test sent to a conversation is in
   exactly one bundle.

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
| J8, F9 | A workspace migration of the Claude-served general names Claude and is refused before any change; the conversation keeps its workspace | `workspace_settle_io.py`, last step | passes |
| J9, F11 | The Matrix host stalls on the body-status call at turn start. The turn starts after the host's deadline and answers with the last authenticated body | `original_delivery_io.py`, "stalled Matrix host" | passes |
| J12 | Claude's quota runs out after the original was accepted and work was seen. The original stays on Claude and its session, no other provider is called, no fallback is recorded, and it is not resubmitted as a first attempt | `provider_quota_io.py`, "Claude limited after acceptance" | passes |

Not added in M1:

- **J6, F10** (a heartbeat return settled `retained_unsent`, then a generic
  settlement, then an owner resume). The failure happens only on the
  Claude-served general's heartbeat delivery path. No journey has a fixture
  for that path today: `heartbeat_io.py` drives a Codex general through
  bounded idle turns, and its controller calls come from the Codex thread.
  The case needs a Claude-general heartbeat fixture whose controller calls
  come from the worker. It remains an open M1 item; the core-level
  regression test for F10 is M2 (A.2.1).
- **The Claude stop-hook form of J5/J7.** In the target contract, the adapter
  asks the core before each continuation (A.3). It is exercised against the
  reference adapter by the conformance suite in M2 (A.4). On the old engine
  the same sequence runs on the Codex native goal (row above).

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
| J4 | `sessions.codex_thread_id` (fixture plumbing) | bundle `native.session` |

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
| `session_requests_io.py` (J4) | 61 | session requests 11, instructions 10, sessions 5, public deliveries 5, turns 4, results 4, deliveries 5, direct parents 3, native messages 2, other 6 |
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
- Control state in `bot_state` is matched by the conversation's topic id at the
  end of the key; the global keys stay with the body.
- The restore target is this engine's schema. Restoring into the new engine is
  M4 (R2, R3).
