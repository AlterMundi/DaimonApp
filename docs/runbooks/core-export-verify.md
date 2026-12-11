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

## Journeys (M1 port, §2.1 rule 3)

J1-J4 and J7 end every run with `continuity_observation.round_trip`
(`tests/continuity_observation.py`): the journey store is snapshotted,
every conversation exports, verifies exactly, restores into an empty store
that verifies exactly, and each Telegram original the test sent to a
conversation is found in exactly one bundle. The journeys' stores are the
first export/verify fixtures. The parity soak reports the same check as
`continuity` in its report and fails when it fails.

Assertions moved from the old store to engine-neutral observation:

| Journey | Before | Now |
|---|---|---|
| J7 `stopping_io.py` | `incoming_updates.status == 'stop_held'` | bundle outcome `held` |
| J7 | `count(stop_operations) == 0` | no stop operation in either conversation's bundle |
| J7 | global admission epoch unchanged (`bot_state`) | dropped: it observes the global Stop epoch, a mechanism of class F4; the outcome (no stop, both turns still running, no interrupt) is still asserted |
| J3 `media_steer_io.py` | `count(turns)` over the store | the topic's turns in its bundle |
| J3 | `incoming_updates.status` `undetermined` / `started` | bundle outcome `uncertain` / `in_flight` |

The other reads of the old store in these scripts (fixture seeding of retained
global Stop operations, diagnostics printed on failure, and the J4 scripts'
reads of routing tables) remain. They are converted in the second pass of rule
3, before the first gate that runs them against the new engine, or dropped with
the mechanism they observe once its M0 verdict is *drop*.

Still to add for the M1 gate (§2.1): the rule 5 class cases (J8 F9, J6 F10,
J9 F11, J4 F14(b)) and the review cases (J1 lost last-part acknowledgement
with a restart, J3 lost steer acknowledgement with a restart, J4 consultation
Claude → Codex and Codex → Claude, the combined J5/J7 sequence, J12 quota after
acceptance).

## Known limits

- Artifact bytes are carried as links and digests only; they live in the
  configured artifact store, outside the Gateway store.
- Control state in `bot_state` is matched by the conversation's topic id at the
  end of the key; the global keys stay with the body.
- The restore target is this engine's schema. Restoring into the new engine is
  M4 (R2, R3).
