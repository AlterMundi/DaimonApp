# Cut-over: a fresh Integradora on Claude Code Mode

Decision (Nicolás, 2026-12-05): the existing general conversation's history is
**not** migrated.

- The current general (session 28, Telegram topic 352477) is retired by
  renaming it **IntegradoraCodex**. It stays on Codex as it is, readable, as
  archive and fallback.
- A **new** topic, **Integradora**, becomes the general conversation. It starts a
  fresh Claude Code Mode session whose only context is what any daimon should
  be able to boot from ([daimon-boot-checklist.md](daimon-boot-checklist.md)).
- The point is to test how far a daimon can be rebuilt from its declared
  sources.

Do not cut over without CompAII. Nothing below has been executed.

## Preconditions (all must hold)

1. **PRs merged and deployed** on the receiving line:
   - #1288: delivery sink and journal;
   - #1289: controller operations for Claude;
   - the cut-over PR: anchor, Telegram route, echo, role contract, boot checklist.
2. **Qualification.**
   - `python3 -B scripts/integrator_claude_qualification.py --rust` reports every
     implemented duty `ok`.
   - Remaining gaps (steer, voice/files, Telegram `/goal`) are accepted
     explicitly by Nicolás for the first period. Until then, voice and files go
     through the app's text route or IntegradoraCodex.
3. **IntegradoraCodex is quiescent.**
   - `topic_harness_migration.py entry-readiness` on session 28 shows no
     active Codex goal and no running turn.
   - Its uncertain originals (40 on 2026-12-05) are inspected and settled by
     evidence (`input trace`, retained results, recipient confirmation). None
     is replayed. Those that stay uncertain stay recorded on IntegradoraCodex.
4. **Boot packet for Integradora**, a console profile with:
   - `codeMode`, `strictMcpConfig`, an account pool or pinned slot;
   - `standingIdentityFirst`;
   - `sharedDmk`, `matrixFoundation`, `matrixMessaging`;
   - `sharedSkillsDirectory` (daimon-gateway, daimon-memory-kit, daimon-chat);
   - `mcpServers` carried from Codex (`topic_harness_migration.py parity` /
     `carry-servers`);
   - session instructions pointing to the role contract
     (`docs/integrator-role-contract.md`), the compaii-goals canonical sources
     index and the foundation;
   - no `continuitySeed` or history seed.

   Check: `python3 -B scripts/daimon_boot_qualification.py packet --profile ...
   --instructions ...` returns `ok`.
5. **Disposable rehearsal.** Run the same config change on a disposable topic
   and pass `daimon_boot_qualification.py plan/grade` with a recorded
   transcript.

## Cut-over (one restart, atomic)

The general conversation is configuration: every duty reads `cfg.entry()`,
the Telegram echo selection (`telegram_entry_projection` in `bot_state`) is
rewritten from that config at startup, and the Claude route follows
`general_harness`. The rebind is therefore one config change plus one restart:

1. Create the Telegram topic **Integradora** in the same forum (owner action) and
   note its topic id `N`.
2. Rename topic 352477 to **IntegradoraCodex** (owner action, `/rename`). This
   changes the presentation only, not its session.
3. Edit the Gateway TOML `[interaction]`:
   - `topic_id = N`
   - `general_harness = "claude"`
   - add `{ name = "IntegradoraCodex", topic_id = 352477 }` to `targets`, so the
     archive stays reachable through `/interaction`, routing and reads
   - `[interaction.claude_foreground]` points at the Integradora console profile
     (`--topic-models-v1`)
4. Restart the Gateway once. At startup:
   - the entry session for topic `N` is created;
   - it receives its binding anchor (`claude-general:<uuid>`);
   - the echo selection moves to `N`.
5. Mail that has not been offered yet is rebound to the new binding at its next
   admission. Returns already reserved on session 28 stay there and are not
   moved, consistent with a fresh boot.
6. Carry the heartbeat (owner socket). The startup log and `heartbeat status`
   name the command (`previous_entry_producers`):
   `heartbeat carry-entry 28 GENERATION`, with session 28's current generation.
   It refuses while session 28 holds a pending or uncertain heartbeat return;
   let that settle on session 28 first. Counters, cursors, continuous mode,
   resources and review are kept; see docs/interaction-heartbeat.md.

## Verification right after

- `general deliveries` (owner socket) reports `harness: claude`.
- One app message and one Telegram message to Integradora each get one Claude
  reply and one echo pair.
- `capabilities` from Integradora lists the full controller.
- `/interaction` can still read IntegradoraCodex.
- The heartbeat status shows the producer configured for the new entry, with
  `carried_from.from_session = 28`. Leave it paused until the first manual
  heartbeat delivery is observed.
- Run the boot probes (`daimon_boot_qualification.py plan --role integrator`)
  as ordinary messages from Nicolás and grade the transcript.

## Milestone acceptance (live, attributed; results go to docs/interaction-roadmap.md)

1. **Mail handed between sessions.** A mail is opened by the wrong session
   and handed to the right one. Pass:
   - the original stays retained and attributed (author and on whose behalf);
   - the right session receives it through a handoff (`session_request` /
     `dispatch` with the original reference), not by a resend from Matrix;
   - both sessions can still read it;
   - there is exactly one distribution job and no duplicate reply.
2. **Human-message priority, one measured run.** The general has 3 queued
   attributed requests (deliveries or routed returns) and 1 human message
   arrives. Measure:
   - when the human message started, relative to the queued requests;
   - its latency from capture to the start of its turn;
   - that no queued request was lost or replayed.

   Record the three timestamps per item and the outcome. Until Claude steer
   lands (a known gap), the expected result is that the human message runs
   next after the current turn, ahead of the queued deliveries that have not
   started yet. Any other order is recorded as a finding, not hidden.

## Rollback (rebind)

1. Restore the previous `[interaction]`: `topic_id = 352477`, `general_harness`
   unset, and the previous targets.
2. Restart once.
3. Carry the heartbeat back: `heartbeat carry-entry 63 GENERATION` with the
   Integradora session's current generation. Session 28 gets its producer back
   with the counters accumulated meanwhile and its own earlier return history.

IntegradoraCodex is the general again, with its Codex thread and history
untouched. Integradora keeps its Claude session and journal, so a later
cut-over resumes the same session instead of starting a new one. Deliveries
that were uncertain on Integradora stay uncertain and are never replayed.

## After cut-over

- Children's daimons: run the same boot checklist (role `daimon`) against each
  child's fresh session.
- Close the remaining gaps:
  - steer of a running Claude turn;
  - voice and files to the general;
  - Telegram `/goal` forwarded to Claude `/goal`.
- Proposed guide and skill additions, from the lessons learned:
  - `daimon-gateway` skill: uncertain-send recovery with the recipient
    confirmation example; one owner per task with bounded consultation;
    admission versus the verified effect.
  - Reports guide: reading a periodic source needs its containing return id,
    not only the source revision ("route unavailable" was a missing return id).
  - DaimonApp guide: the Sessions history and Conversation surfaces (audio
    controls) are different; name the one the human is on.
