# Ecosystem capability catalog (Rewrite acceptance list)

**Stable id:** `ecosystem-capability-catalog`. It was first published in
CompAII's Home under that id on 2026-12-13 (#1586). This file is the same
catalog in the repository, and from this revision on it is the source: a Home
copy is republished from it, under the same id with `--expected-current`,
for the same five recipients.

**Revision:** 2026-12-18, the lean v1 list frozen (#1638, Part of #1586).
Rows come from the catalogs of 2026-12-13 (DaimonGateway core, satellites;
operations receipts `capability-catalog-gateway-20261213.md` and
`capability-catalog-satellites-20261213.md`), reclassified with the decisions
below; 2026-12-23, production scenarios, status and the move gate added. Their evidence columns (code, store counts, last use) stay in those
receipts; this file keeps the scenario, the owner and the class.

## How to read it

- **class**: `keep` the Rewrite must have it; `drop` not migrated;
  `transition` kept until cutover, deleted at M6 (#1596); `next-stage` after
  this migration (Goose, #1632, with Freehand, #1719); `out-of-scope` an
  external product, not part of this gate; `doubt` not decided.
- **basis**: `N` Nicolás's decision (#1586, 2026-12-14 03:33 and 05:28 UTC;
  #1638, 2026-12-17); `R` both reviewers (SabioGPT, SabioClaude) agreed,
  Antigravity concurred and Nicolás accepted the rest of that pass ("lo demás
  me parece ok"); `P` the catalog's own pre-class, not decided by anyone.
- **gate**: `core` the new core in this repository must show it;
  `ecosystem` owned outside the core (its own repository or service) and
  watched by the live probes where one exists.
- **The v1 list** is every row with class `keep` and gate `core`, for the
  harnesses of this migration: Claude (Agent SDK, standard mode, #1628), Codex
  (stock upstream, #1633), Antigravity and Muse (ACP, #1629, #1631).
- **production** (v1 rows): for each surface where somebody meets the
  capability, the scenario that shows it on the production entry
  (`daimon-entry`), as ``SURFACE: `path::case` ``, or `SURFACE: missing`.
  Surfaces: `telegram`, `web` (DaimonApp), `miniapp`, `voice`, `matrix`
  (peers), `daimon` (what the daimon itself gets: its tools, its prompt) and
  `owner` (the host). The case is its whole name, as its suite prints it when
  it passes, and in a suite that runs per route, the case of one route.
- **test scenarios (do not count)**: scenarios on the test entry, an adapter
  alone or a library. They are kept, and never make a row shown.
- **open**: what no scenario shows yet. It never counts as covered.
- **status** (v1 rows): `shown` when every surface has its production
  scenario and nothing is open; `missing` otherwise. The check computes it, so
  it cannot be written by hand.
- **used** (v1 rows): when a conversation uses the row. `always`; `none` (a
  service that no move of a conversation takes away); or the evidence of its
  use, which `scripts/topic_acceptance.py` counts. `a+b` is both.
- **set** (v1 rows): what an entry's configuration needs for the row to work
  there. Merged code that no entry turns on is not a live capability.
- **decision**: a person's word about this row, as `YYYY-MM-DD CITATION WHAT`.
  CITATION is `telegram:MESSAGE_ID`, a numbered answer (below) or the link of a GitHub comment, never the
  person's words. WHAT names what the catalog may lose by it: `class`, `missing`,
  `scenario`, `open`, `surface`, `used`, `set` (the losses below). One citation
  decides one row. The word to move a conversation without a row is not written
  here: it is given at the move ("The gate of a move").

A row outside the v1 list may leave out the last five cells.

## Release gate

The executable scenarios are the release gate; they need no model and no
quota (native fixtures stand in for every harness). In CI, the `core` job runs
`scripts/v1_acceptance.py`: every row is well formed, every named scenario
exists, and every named scenario runs in CI. The same job runs the scenarios
themselves (core journeys, route conformance, route journeys, Claude, pool and
kit checks, the crates' tests). A release is built only from a commit whose CI
passed. A row leaves the list only by a recorded retirement: a commit that
changes its class and cites the decision.

**Nothing is lost against the base branch.** The same script compares the
catalog with the base's (`--base-ref`). Without a decision of a person, new in
that change and in that row (a message the base cites nowhere), it refuses: a
row that disappears; a class that goes down; a v1 row that was shown and is missing, or a new one that nothing
shows; a scenario that goes while its suite still runs it, or with none in its
place; a production scenario less on its surface, also when another surface
names it, or a surface less; one more open part, or one closed with no new
production scenario; a `used` or a `set` that asks for less. Only the base is
read: a citation deleted in one change could be used again in a later one
(#1941). The rows missing when the gate was added are its starting point: they may
only go down. Whether a scenario shows what its row says is a judgement
no script makes: every change of a row's statement, owner, class, scenarios, open
parts, use or settings is printed as a `review:` line, also from shown to shown.

**Every release.** A push to master runs every production scenario, whatever it
touched. Only a complete run that passed writes the commit's record (the
`v1-acceptance-record` artifact), and `scripts/v1_acceptance.py --release COMMIT`
fails without it; with `--bin DIR` it also refuses binaries that were not built
from that commit, unchanged. `daimon-deploy build` asks for the record, and the
core's package for both
([switch-on](runbooks/core-rewrite-switch-on.md), section 1).

### The gate of a move

`daimon-engine-flag` holds this catalog as it was at its commit
(git gives it to the build). It gives no conversation to the new core
(`begin KEY new`, `assign KEY new`, or the flip of a handover begun some other way)
without an
acceptance report for that conversation and that commit, at most a day old. Both
hold again at the flip itself; a conversation that flipped is never held:

```sh
python3 -B scripts/topic_acceptance.py $KEY --entry $ST/entry.json \
  --flag $PKG/bin/daimon-engine-flag --store $OLD_STORE \
  --gateway $OLD_GATEWAY_TOML --out $WORK/acceptance.json
$PKG/bin/daimon-engine-flag acceptance $KEY $WORK/acceptance.json   # judges it, moves nothing
```

Each row the conversation uses, or its person uses towards it, is shown on the
surfaces it is used from and has its settings on, or the person
lets go of that row for this conversation. The refusal lists the rows that do not, and the three ways to clear
each: a production scenario in a new release, the setting, or the word
(`--word ROW=MESSAGE_ID`, a message the person wrote, one per row, and none that
the catalog cites, in that row or any other). A move that changed the owner has
used its words: the flag store's history refuses them, under the lock that
changes the owner, for another row or another conversation of that chat. The same
conversation may move again with its own; a refused or aborted move uses none,
and `acceptance`, which reads no store, cannot tell. There is no other way to move
without a row.

One report may speak for a class. Topics that use the same capabilities, on the
same harness, are of one class: the command computes it from the uses its report
found in the topic's own history, and nobody names it. A handover that began
without a report is given one (`topic_acceptance.py ... --for HANDOVER`,
`daimon-engine-flag STORE accepted ID REPORT`): the first topic of a class in a
release is judged as above, and for a day that judgement stands for the others of
the class, each of which still has its own uses measured. The command refuses each
topic whose class has no valid report for this commit. `class-stop` holds the
moves of one class, `class-go` lets them go on, `classes` lists them. A topic with
something that is its own needs its own report (`--own`), and so does one with a
word of the person: an MCP server that its session used and the entry lacks, say,
or a session nobody read. The conversation of a report of its own is judged alone.

Several rows may be asked in one numbered message. Each answer is one word, cited
as `telegram:QUESTION_ID/ANSWER_ID#N` (`--word ROW=QUESTION_ID/ANSWER_ID#N`): what a
number means is fixed before it is answered. The script checks in the store that
all of this, and refuses the citation otherwise:

- The question's first line says that each number decides one row, so that the
  person consents to the form too: "Each number decides one row" or "Cada número
  decide una sola cosa" (the rest of the line is free). Its item N ends in `(ROW)`.
- The answer is to that question, which whoever cites does not choose: the one it
  replies to, or, when it is no reply, the last message with numbered lines that
  the daimon sent before it in that conversation.
- The person wrote the answer: a forwarded message is not their word, in a whole
  message either. The Gateway's own mark proves it, so a message older than the
  mark is refused too.
- The answer has only numbered lines (`N.`, `N)`, `N-`, `N:` or `N` and a space, at
  the start of each), and no number twice. Any other text may change what the
  numbers say, so the person is asked again. The question pasted back does not
  count, and is not shown as the answer.

The report shows the question's first line, the item, its answer and the whole
message, and whoever reads it judges whether the answer lets go. A whole message
and one of its numbers are never two words. `--answers DIR/core.sqlite` reads both
messages from a conversation of the new core. In a `decision` cell the check of the
catalog sees only the form. Two limits: a message edited later is not seen (the
Gateway receives no edits, so the first text stays), and neither is that it replied
to a message of another chat.

With `--replaces KEY`, a fresh topic is held to what
it uses itself and to what the one it takes over uses, each with its own harness;
a harness the report cannot tell counts as any. `begin KEY
old`, `abort`, `stop` and `recover` never ask for a report.

The report compares the MCP servers that the old engine gives the topic (its
Gateway's configuration, the topic's console profile, its Home grant) with the
entry's list, and prints the ones that are lost. With one lost, or an old list
it cannot read (a harness whose servers are in its own files), `mcp_servers` is
not set, so `mcp-per-topic` holds the move. A `used` cell `mcp:NAME` counts the
servers of that name that the topic had. A Claude session also gets servers from
its account or a plugin, which no configuration of the Gateway names: only its
transcript tells which it used. So a topic that Claude ever served needs
`--session TRANSCRIPT...` with every one of its Claude sessions. The report counts
the servers they called, names those they were only offered, and, for each one not
given, says so and does not set `mcp_servers`. Sessions of another harness are
named as not read.

A conversation the new core creates by itself has nothing to lose and is not
gated. The report is evidence honestly gathered, not a signature: whoever can
write the store can forge it.

In production only a few model-free probes run, every 15 minutes
(`scripts/live_probes.py`, runbook
[rewrite-live-probes](runbooks/rewrite-live-probes.md)). No full model run of
the scenarios across the bodies.

## Decisions applied

- Every `tr-*` row → **transition** (N).
- `h-codex` → **keep** (N): stock upstream Codex, no fork (N 12-14 05:28)
- `adapter-codex` → **keep** (N): stock upstream Codex, no fork
- `h-codex-goals` → **keep** (N): follows the Codex decision (both reviewers: every Codex row follows it); goals are Gateway-owned
- `h-codex-session-profiles` → **drop** (N): explicit config instead (N 12-14 03:33)
- `codex-currency` → **transition** (N): 0.177.4-compaii fork frozen for the old engine, retired after cutover
- `h-claude-sdk` → **keep** (N): one Claude adapter: Agent SDK, standard mode (#1628)
- `adapter-claude` → **keep** (N): one Claude adapter: Agent SDK, standard mode (#1628)
- `h-claude-console` → **transition** (N): console adapter is transition only, until cutover
- `h-claude-code-mode` → **drop** (N): no native Code Mode; a later cross-harness layer
- `h-antigravity` → **keep** (N): served by adapters/acp (antigravity-turn.mjs)
- `adapter-acp` → **keep** (N): live Antigravity and Muse run on adapters/acp
- `adapter-antigravity` → **drop** (N): adapters/antigravity is unused legacy
- `h-antigravity-matrix` → **drop** (N): adapters/antigravity is unused legacy
- `h-muse` → **keep** (N): Muse keeps its 3D generation (#1631)
- `adapter-muse` → **keep** (N): Muse keeps its 3D generation (#1631)
- `orig-lean-resume` → **keep** (N): Muse-adapter-only option, never in daimon-core (#1631)
- `h-qwen` → **drop** (N): Qwen dropped
- `h-minimax` → **drop** (N): MiniMax dropped
- `h-goose` → **next-stage** (N): Goose leaves this migration; next stage with Freehand (#1632, #1719)
- `orig-repetition-guard` → **drop** (N): old repetition.rs dropped; replaced by the harness-agnostic loop brake (row loop-brake)
- `h-loop-guard-alerts` → **transition** (N): Claude-console only; consoles are transition; the brake is harness-agnostic (loop-brake)
- `loop-guard-alerts` → **transition** (N): Claude-console only; consoles are transition; the brake is harness-agnostic (loop-brake)
- `s-stop-global` → **keep** (R): human only, as a fan-out of per-topic interrupts; a human Stop also ends that human's chain eligibility (N)
- `c-goal-delegation` → **keep** (R): both reviewers: keep (J5 protects it)
- `reso-net` → **out-of-scope** (N): external product: out of the acceptance gate
- `vital-observatory` → **out-of-scope** (N): external product: out of the acceptance gate
- `wiggle-stash` → **out-of-scope** (N): external product: out of the acceptance gate
- `holodeck` → **out-of-scope** (N): external product: out of the acceptance gate
- `daimoncraft` → **out-of-scope** (N): external product: out of the acceptance gate
- `beacon-outreach` → **out-of-scope** (N): external product: out of the acceptance gate
- `collective-research` → **out-of-scope** (N): external product: out of the acceptance gate
- `daimon-mesh` → **out-of-scope** (N): external product: out of the acceptance gate
- `homemaker` → **out-of-scope** (N): external product: out of the acceptance gate
- `shared-work-graph` → **out-of-scope** (N): external product: out of the acceptance gate
- Added rows (section C): the identity `.last-valid` fallback (N), the
  harness-agnostic loop brake (N), the zero-quota canary adapter (N), chained
  handoffs keep their human authority (#1586, 2026-12-14 01:03), process
  ownership (#1586, 2026-12-14 00:59), one-way continuity and audience up to
  visible delivery (both reviewers: missing), and the two sign-in scenarios
  of daimon-cluster (#1586, 2026-12-14 02:06).

## Not decided (for Nicolás)

66 rows are still `doubt`; none of them is in the v1 list.
- Core (35): `tg-stickers`, `tg-callback-buttons`, `cmd-fork`, `cmd-cd-pwd`, `cmd-codex-passthrough`, `cmd-history-sessions`, `cmd-retry-pending`, `cmd-stop-args`, `cmd-plan`, `cmd-default`, `cmd-login`, `cmd-never-used`, `cmd-icon`, `cmd-allow-deny`, `cmd-limits-lane-restart`, `orig-handoff-ack`, `route-semantic`, `route-private-projection`, `h-claude-native-renewal`, `h-native-account`, `c-conversation-requests`, `c-coordination-graph`, `c-dialogue`, `g-goal-recovery`, `hb-lane-session-progress`, `hb-readiness-resources`, `hb-sysops-window`, `al-alerts-repair`, `al-supervision-projection`, `ob-observer`, `ob-cards-activity`, `ob-presentation`, `ob-ascii`, `web-voice-live`, `adapter-home-kit`.
- Ecosystem (31): `app-coordination-graph`, `app-heartbeat-view`, `app-traffic-meter`, `app-session-brief`, `app-school-mission`, `td-reactions`, `voice-live-openai`, `voice-native`, `voice-codex`, `voice-qwen-dialogue`, `voice-studio`, `voice-sonic`, `avatar-mission`, `companion`, `visual-reference`, `nexus-operator`, `client-android`, `client-ios`, `model-registry`, `parity-soak`, `matrix-operator-script`, `routing-eval`, `deploy-teledaimon`, `alerts-hosted-runtime`, `dmk-embedding-health`, `matrix-tribu-human`, `home-browser-desktop`, `bitacora-desk`, `cluster-codex-renewal`, `desktop-x11`, `integrators-activity`.

Counts: keep 197, doubt 66, drop 33, transition 18, next-stage 1, out-of-scope 10; v1 121 rows, 55 shown on the production entry, 66 missing.

## A. DaimonGateway core

### 1. Telegram ingress and egress

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| tg-poll-ingress | Given a human writes in a topic, when TeleDaimon polls, then the Gateway admits the update durably before the cursor advances | Integradora | keep | P | core | `tests/core_journeys/j_flip.py::M4 Telegram: a core failure after admission keeps the update; applied once after redelivery`<br>`tests/core_journeys/j_flip.py::M4 a flag that cannot record is never a received stop (web 503, Telegram offset kept)` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::3 lost journal ack, restart`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::3 the poll cursor waits for the update to be kept`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::3 a TeleDaimon of its own asks again for an update that was not kept` | shown | always | — | — |
| tg-topic-conversation | Given a forum topic, when its first message arrives, then it maps to one conversation/session with its own title and facts | Integradora | keep | P | core | `crates/daimon-entry/tests/unit/ingress.rs::another_thread_is_refused`<br>`crates/daimon-engine-flag/tests/scoped.rs::a_host_of_one_conversation_never_takes_another_conversations_items`<br>`crates/daimon-engine-flag/tests/handover.rs::assign_names_the_owner_of_a_new_conversation_only` | A topic the person opens still needs its entry set up by hand (#1778): what opens it by itself is built and switched off, only for one that a daimon creates (one the person opens is the old engine's until the report of its class is made), and the row waits for its scenarios with the switch on. Until then a conversation of the old engine does not find a topic born on the new core that has no door, and a request to it by name from the new core is declined at once. | telegram: `tests/core_journeys/j_everyday.py::E6 two topics side by side, each with its own conversation and folder`<br>telegram: `tests/core_journeys/j_topic_open.py::O1 a person opens a Topic, writes and is answered`<br>telegram: `tests/core_journeys/j_topic_open.py::O2 a daimon creates a Topic and it is given work at once`<br>telegram: `tests/core_journeys/j_topic_open.py::O3 a limit holds one: said once, and it opens when there is room`<br>telegram: `tests/core_journeys/j_topic_open.py::O4 it does not open twice: told, kept, and opened by hand`<br>telegram: `tests/core_journeys/j_topic_open.py::O5 one nobody uses is stopped, and opens again with the next message`<br>telegram: `tests/core_journeys/j_topic_open.py::O7 its harness does not stay up: tried again, told, and served by hand`<br>telegram: `tests/core_journeys/j_topic_open.py::O8 the host stops in the middle of an opening: the next tick goes on`<br>telegram: `tests/core_journeys/j_topic_open.py::O9 an upgrade, a way back and an opening never cross, and a failed copy changes nothing`<br>telegram: `tests/core_journeys/j_topic_open.py::O10 one whose entry is gone opens again, and never on a release that cannot take its state`<br>telegram: `tests/core_journeys/j_topic_open.py::O11 one that moved, and a dormant one, are never opened as if they were born here` | missing | always | — | — |
| tg-reaction-received-accepted | Given an original, when the Gateway receives it then the harness accepts it, then the bot sets reaction stage 1 then stage 2 | Integradora | keep | P | core | `tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible`<br>`tests/core_journeys/j17_rate_limit.py::J17 a 429 stops every writer; the final reply goes first when it lifts` | — | telegram: `tests/core_journeys/j_reactions.py::R1 received, incorporated, answered; typing while it works` | shown | always | — | — |
| tg-drafts-streaming | Given a running turn, when partial text exists, then it is seen in the turn's one progress message while it is written, and replaced by the final answer | Integradora | keep | P | core | `tests/core_journeys/j17_rate_limit.py::J17 a private chat gets no draft, and its answer once`<br>`tests/core_journeys/j17_rate_limit.py::J17 a draft refused for good is tried once; the reply takes the next free write`<br>`crates/daimon-core/tests/words_first.rs::a_stopped_turn_shows_no_draft`<br>`crates/daimon-core/tests/progress_message.rs::an_answer_seen_while_it_was_written_is_there_before_that_goes` | Built: the text being written stands in the progress message, above its last line and at its pace (after 10 s of quiet, then at most every 30 s), its end when it does not fit; also in a turn that completed no text yet. Its journeys, P15 to P18 of `j_progress`, have not passed in CI yet. | telegram: missing | missing | always | — | — |
| tg-final-answer | Given a turn completes, when its final text is ready, then one answer is published in the topic (split into parts if long) | Integradora | keep | P | core | `tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible`<br>`crates/daimon-core/tests/long_answers.rs::a_long_answer_is_written_as_ordered_parts_within_the_limit`<br>`crates/daimon-core/tests/words_first.rs::a_long_message_is_told_once_in_its_pieces` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::5 a long answer in parts within the limit` | shown | always | — | — |
| tg-media-ingress | Given a photo, document, video or media group, when sent, then it becomes an original attachment collected into the topic workspace | Integradora | keep | P | core | `tests/core_routes/kit_checks.py::K44 images reach Muse and its workspace` | — | telegram: `tests/core_journeys/j_files_in.py::N9 the members of an album arrive`<br>telegram: `tests/core_journeys/j_files_in.py::N6 a long clip and other sound go as they are where the harness takes sound`<br>telegram: `tests/core_journeys/j_files_in.py::N1 a picture is downloaded once and goes with its message`<br>telegram: `tests/core_journeys/j_files_in.py::N13 a file over 20 MB comes through a local Bot API, and is kept when not given as is`<br>telegram: `tests/core_journeys/j_everyday.py::E3 an ordinary video and a PDF are kept for the session` | shown | kind:media | — | — |
| tg-forward-context | Given a forwarded message, when admitted, then its origin is kept with the original | Integradora | keep | P | core | — | — | telegram: `tests/core_routes/journeys.py::J28 claude-agent-sdk: it is told who wrote what a person forwards, and a forward commands nothing`<br>telegram: `tests/core_routes/journeys.py::J28 codex: it is told who wrote what a person forwards, and a forward commands nothing`<br>telegram: `tests/core_routes/journeys.py::J28 acp-antigravity: it is told who wrote what a person forwards, and a forward commands nothing`<br>telegram: `tests/core_routes/journeys.py::J28 acp-muse: it is told who wrote what a person forwards, and a forward commands nothing` | shown | kind:forward | — | — |
| tg-voice-ingress | Given a voice note, when received, then ASR produces an attributed transcript input without blocking dispatch | Voice | keep | P | core | `crates/daimon-entry/tests/unit/ingress.rs::what_was_said_is_the_message_and_is_shown` | — | telegram: `tests/core_journeys/j_files_in.py::N2 a voice message is written down once, in its place`<br>telegram: `tests/core_journeys/j_files_in.py::N4 a Stop does not wait for a clip` | shown | kind:voice | voice | — |
| tg-file-egress | Given a turn produced files, when it completes, then they are sent as document/photo/audio/video to the topic audience | Integradora | keep | P | core | — | — | telegram: `tests/core_journeys/j_files.py::F1 a file and a picture arrive once, as the turn made them`<br>telegram: `tests/core_journeys/j_files.py::F2 a picture refused as a photo goes as a document`<br>telegram: `tests/core_routes/kit_checks.py::K84 a file an answer names arrives in the topic, a stopped one is told`<br>telegram: `tests/core_journeys/j_files.py::F7 a video and a sound play in the chat, or go as a document` | shown | files:out | — | — |
| tg-stickers | Given the daimon chooses a sticker, when it replies, then a sticker is sent | Integradora | doubt | P | core | — | — |
| tg-typing-action | Given a turn runs, when time passes, then the bot shows typing | Integradora | keep | P | core | — | — | telegram: `tests/core_journeys/j_reactions.py::R1 received, incorporated, answered; typing while it works` | shown | always | — | — |
| tg-rename-icon | Given a session title or icon changes, when the owner or daimon renames, then editForumTopic updates the topic | Integradora | keep | P | core | — | Built: /icon, and a name or an icon changed in Telegram's own interface, which reach the entry's /status, and the name the app too (the app shows no icons). Their journeys, C11 and C12 of `j_entry_commands` and D4 of `j_rewrite_entry`, have not passed in CI yet. | telegram: `tests/core_journeys/j_rewrite_entry.py::D3 the same commands typed in Telegram`<br>telegram: `tests/core_journeys/j_entry_commands.py::C5 /rename renames the topic once through the relay`<br>telegram: `tests/core_journeys/j_entry_commands.py::C6 one rename at a time, and an unanswered one is uncertain`<br>web: `tests/core_journeys/j_rewrite_entry.py::D2 /rename and /new typed in the app are seen in Telegram and in the app` | missing | command:rename, command:icon | — | — |
| tg-bot-traffic-cooldown | Given many sends, when the bot nears Telegram limits, then traffic is coalesced with a bot-wide cooldown | Integradora | keep | P | core | `tests/core_journeys/j17_rate_limit.py::J17 a 429 stops every writer; the final reply goes first when it lifts`<br>`crates/daimon-core/tests/classes.rs::f15_replies_before_projections` | — | telegram: `tests/core_journeys/j_files.py::F4 a rate limit holds a file`<br>telegram: `tests/core_journeys/j_reactions.py::R4 a 429 holds every write; the answer goes first`<br>telegram: `tests/core_journeys/j_reactions.py::R7 a 429 holds every process of the bot`<br>telegram: `tests/core_journeys/j_reactions.py::R11 a burst stays under the bot's budget; every answer goes, reactions are left out` | shown | always | — | — |
| tg-owner-recovery | Given an original whose owner is uncertain after restart, when recovery runs, then the original is re-bound once, never replayed | Integradora | keep | P | core | `tests/core_journeys/j16_first_delivery.py::J16 first delivery with a lost acknowledgement (restart)`<br>`tests/adapter_conformance/src/cases.rs::restart_recovers_late_outcome`<br>`tests/core_journeys/j02_faults.py::J2 gateway_restart` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::4 lost send answer: one message, uncertain`<br>telegram: `tests/core_journeys/j_reactions.py::R10 killed at work: one original, read once, answered once or told once as not confirmed` | shown | always | — | — |
| tg-callback-buttons | Given a native question or approval, when the human taps an inline button, then the answer goes to the live responder | Integradora | doubt | P | core | — | — |
| tg-set-commands | Given startup, when the bot registers, then the command menu is set | Integradora | keep | P | core | — | No new-core test registers the bot command menu (setMyCommands). | telegram: missing | missing | none | — | — |

### 2. Telegram commands

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| cmd-stop-topic | Given a running turn, when the human sends /stop or a stop phrase (pará, stop, basta, frená), then only that topic's turn is interrupted | Integradora | keep | P | core | `tests/core_journeys/j05_j07_goals_stop.py::J7 stop one conversation; pause survives restart`<br>`crates/daimon-entry/tests/unit/ingress.rs::stops_from_a_command_or_a_typed_stop_order_are_controls`<br>`tests/adapter_conformance/src/cases.rs::interrupt_affects_one_turn` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::4 stop and resume with a return pending`<br>telegram: `tests/core_journeys/j_reactions.py::R3 a stop takes the reaction away`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::A2 a new /stop of a stopped conversation is answered once`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::P a stop order in words interrupts only the turn of its topic` | shown | always | — | — |
| cmd-resume | Given a stopped topic, when the human resumes, then it serves again with retained originals | Integradora | keep | P | core | `tests/core_journeys/j05_j07_goals_stop.py::J7 stop one conversation; pause survives restart`<br>`crates/daimon-core/tests/invariants.rs::a_resume_before_the_stop_is_confirmed_is_refused`<br>`crates/daimon-entry/src/ledger.rs::an_early_resume_is_told_to_the_human` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::4 stop and resume with a return pending`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::D4 a stopped #Rewrite keeps it, the human first`<br>web: `tests/core_journeys/j_rewrite_entry.py::C every command is answered once in the app in every state` | shown | always | — | — |
| cmd-goal | Given a topic, when the human types /goal <objective>, then the harness native goal (or Gateway loop) is set, paused or cleared | Integradora | keep | P | core | `tests/core_journeys/j05_j07_goals_stop.py::J5 goals inside and outside a turn`<br>`tests/core_routes/journeys.py::J5 codex: the native goal runner is held by the core`<br>`crates/daimon-core/tests/loop_brake.rs::resuming_the_goal_lifts_the_pause` | — | telegram: `tests/core_routes/topic_rows.py::G Claude: /goal sets, shows, pauses, resumes and clears the goal`<br>telegram: `tests/core_routes/topic_rows.py::G Codex: /goal sets, shows, pauses, resumes and clears the goal` | shown | command:goal | — | — |
| cmd-status | Given a topic, when /status, then mode, model, pool slot, usage and running state are shown | Integradora | keep | P | core | — | The scenarios of the usage have not passed in CI yet. The Topic's own view in the app shows the answer only where the entry has `app_stream` set. The B2 scenario sends its commands from DaimonApp only: its `telegram` label is wrong, and the check asks a person to decide before it is taken away. | telegram: `tests/core_journeys/j_rewrite_entry.py::2 /status is answered in the Topic on Telegram`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::B1 /status and /goal of the longest goal reach Telegram`<br>web: `tests/core_journeys/j_rewrite_entry.py::A /status is answered in DaimonApp and in its view of the Topic`<br>web: `tests/core_journeys/j_integradora_bridge.py::C /status and /model typed in DaimonApp to the new core's general are answered there`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::B2 a command goes to the name the Topic has now or nowhere`<br>web: `tests/core_journeys/j_rewrite_entry.py::B2 a command goes to the name the Topic has now or nowhere`<br>telegram: `tests/core_routes/journeys.py::J28 claude-agent-sdk: /status tells how much is left of the limits`<br>telegram: `tests/core_routes/journeys.py::J28 codex: /status tells how much is left of the limits` | missing | command:status | — | — |
| cmd-model-effort | Given a topic, when /model or /effort, then the selection applies to next turns of that harness only; a model outside the list the harness gives is refused, and where it has given none (Muse; any, until it starts after the entry does) the name is taken unchecked and the answer says so | Integradora | keep | P | core | `tests/core_routes/kit_checks.py::K27 Antigravity runs the chosen model and effort`<br>`tests/core_routes/kit_checks.py::K69 a model family is the registry's model at each turn` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::D3 the same commands typed in Telegram`<br>telegram: `tests/core_journeys/j_entry_commands.py::C1 /model and /effort apply to the next turn, in the same native session`<br>telegram: `tests/core_journeys/j_entry_commands.py::C2 background work is never cut by a choice, and holds no message`<br>telegram: `tests/core_journeys/j_entry_commands.py::C3 a choice the adapter refuses is refused before it is kept`<br>telegram: `tests/core_journeys/j_entry_commands.py::C4 a partial reset is checked with the other choice; reset all restores both`<br>web: `tests/core_journeys/j_rewrite_entry.py::D1 /model and /effort typed in the app apply to the next turn`<br>web: `tests/core_journeys/j_rewrite_entry.py::D5 a model the harness does not list is refused in the app and in Telegram`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::D5 a model the harness does not list is refused in the app and in Telegram`<br>web: `tests/core_journeys/j_rewrite_entry.py::D6 a choice is for the harness it was made on` | shown | command:model, command:effort | — | — |
| cmd-new-topic | Given a request, when /new_topic or a creation is asked, then one topic with its own session and workspace is created | Integradora | keep | P | core | — | No new-core test creates a topic with its own session and workspace via /new_topic or a request. | telegram: missing | missing | command:new_topic, creation | — | — |
| cmd-new-clear | Given a topic, when /new or /clear, then a fresh native session starts in the same topic | Integradora | keep | P | core | — | — | telegram: `tests/core_journeys/j_rewrite_entry.py::D3 the same commands typed in Telegram`<br>telegram: `tests/core_journeys/j_entry_commands.py::C7 /new opens a new native session at rest only, and names the topic`<br>telegram: `tests/core_journeys/j_entry_commands.py::C10 /clear does what /new does: a new native session, at rest only`<br>web: `tests/core_journeys/j_rewrite_entry.py::D2 /rename and /new typed in the app are seen in Telegram and in the app` | shown | command:new, command:clear | — | — |
| cmd-fork | Given a quoted message, when /fork, then a new topic with a forked native session is created | Integradora | doubt | P | core | — | Used 8 times from 6 Oct to 23 Dec 2026, last on 12 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-cd-pwd | Given a topic, when /cd or /pwd, then the working directory is changed or shown | Integradora | doubt | P | core | — | Used 4 times from 6 Oct to 23 Dec 2026, last on 8 Oct. On the new core it is answered as unavailable; nothing is decided. Only /cd; /pwd had no use. |
| cmd-codex-passthrough | Given a Codex topic, when /approval /sandbox /add_dir /diff /review /init /compact /fast /search /memory /agents /prompts /environments /logout /doctor, then Codex CLI settings change | Integradora | doubt | P | core | — | — |
| cmd-tui-cosmetic | Given a topic, when /theme /vim /ide /statusline /bug /copy /notifications /mentions, then nothing useful happens on Telegram | Integradora | drop | P | core | — | — |
| cmd-history-sessions | Given a topic, when /history /sessions /use /topic /prompt /role, then past sessions are listed or rebound | Integradora | doubt | P | core | — | — |
| cmd-retry-pending | Given a failed or held turn, when /retry or /retry_turn, then it is retried | Integradora | doubt | P | core | — | — |
| cmd-questions | Given open native questions, when /questions, then they are listed | Integradora | drop | P | core | — | Used 3 times from 6 Oct to 23 Dec 2026, last on 26 Oct. On the new core it is answered as unavailable; nothing is decided. In the old engine /pending is the same command, and it stays (`cmd-pending`). |
| cmd-pending | Given questions, tasks or work that wait for the person, when /pending, then they are listed and each can be settled | Integradora | keep | N | core | — | The core keeps no record of a native question (`orig-questions`), so the list has none, nor the old engine's buttons and history, and its answer says what it leaves out. | telegram: `tests/core_journeys/j_entry_commands.py::C9 /pending lists what waits for the person and what is not confirmed`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::F2 /pending typed in Telegram lists the same there`<br>web: `tests/core_journeys/j_rewrite_entry.py::F1 /pending typed in the app lists what waits for the person`<br>web: `tests/core_journeys/j_rewrite_entry.py::F3 the person takes off in the app what the daimon opened for them`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::F4 in Telegram too, and the daimon learns it once with its next turn` | missing | command:pending | — | 2026-12-23 telegram:158102 missing |
| cmd-stop-args | Given a stop of several topics, when /stop with a subcommand (status, release, resume), then that stop is inspected or released | Integradora | doubt | P | core | — | Used 6 times from 6 Oct to 23 Dec 2026, last on 8 Dec. On the new core it is answered as unavailable; nothing is decided. |
| cmd-plan | Given a Codex topic, when /plan [prompt], then its next turns plan without acting | Integradora | doubt | P | core | — | Used 5 times from 6 Oct to 23 Dec 2026, last on 11 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-default | Given a Codex topic in plan mode, when /default [prompt], then it acts again | Integradora | doubt | P | core | — | Used 5 times from 6 Oct to 23 Dec 2026, last on 11 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-login | Given the owner, when /login, then a Codex account signs in | Integradora | doubt | P | core | — | Used once from 6 Oct to 23 Dec 2026, last on 13 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-never-used | Given a topic, when any of /topic /new_topic /merge /use /sessions /history /clear /retry /compact /init /copy /fast /prompt /approval /sandbox /search /add-dir /config /memory /review /diff /pwd /environments /agents /prompts /mentions /help /doctor /bug /interaction /logout /allow /deny /role /limits /lane_check /restart_bot, then the old engine answers it | Integradora | doubt | P | core | — | None had a use from 6 Oct to 23 Dec 2026. On the new core they are answered as unavailable; those with a row of their own keep it. |
| cmd-merge | Given two conversations, when /merge, then a context packet is exchanged | Integradora | drop | P | core | — | — |
| cmd-nexus | Given a Nexus table, when /nexus, then a Mini App launch is offered | Integradora | drop | P | core | — | Used 11 times from 6 Oct to 23 Dec 2026, last on 26 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-limits-lane-restart | Given the owner, when /limits /lane_check /restart_bot, then quota, heartbeat lane or bot process is inspected/restarted | SysOps | doubt | P | core | — | — |

### 3. Conversations and originals

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| orig-capture | Given a text or voice original from Telegram or web, when received, then it is stored with author, surface and order before any work | Integradora | keep | P | core | `tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible`<br>`tests/core_routes/journeys.py::J11` | — | telegram: `tests/core_journeys/j_files_in.py::N2 a voice message is written down once, in its place`<br>web: `tests/core_journeys/j_integradora_bridge.py::W DaimonApp submission answered in the app through the Gateway`<br>web: `tests/core_journeys/j_integradora_bridge.py::V voice capture transcribed, journaled once and answered in the app` | shown | always | — | — |
| orig-three-stage-delivery | Given an original, when submitted, accepted and answered, then each stage has a durable receipt and uncertain transport is never replayed | Integradora | keep | P | core | `tests/adapter_conformance/src/cases.rs::two_phase_submit`<br>`crates/daimon-core/tests/invariants.rs::exposure_recorded_before_commit`<br>`tests/core_journeys/j02_faults.py::J2 lost_outcome` | — | telegram: `tests/core_journeys/j_reactions.py::R1 received, incorporated, answered; typing while it works`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::4 lost send answer: one message, uncertain` | shown | always | — | — |
| orig-late-packets | Given originals that arrived too late for the live turn, when the turn ends, then they are delivered once as a late packet | Integradora | keep | P | core | `tests/core_journeys/j04_answers.py::J4 F14(b) late packet of web-only originals`<br>`crates/daimon-core/tests/classes.rs::f14_answer_from_the_originals` | — | telegram: `tests/core_journeys/j_everyday.py::E2 what came too late for a turn goes together, once, in the next` | shown | always | — | — |
| orig-steer | Given a running turn, when the human sends more text or media, then it steers the live turn instead of queueing | Integradora | keep | P | core | `tests/core_journeys/j03_steer.py::J3 every input kind reaches the running turn`<br>`tests/adapter_conformance/src/cases.rs::steer_offered_for_every_input_kind`<br>`crates/daimon-core/tests/classes.rs::f13_one_steer_rule` | — | telegram: `tests/core_journeys/j_everyday.py::E1 a text, a reply, a voice message and a file reach the running turn` | shown | always | — | — |
| orig-client-surface | Given an original, when the prompt is built, then one line says Telegram, web, Holodeck or voice and device class | Integradora | keep | P | core | `crates/daimon-core/tests/turn_deadline.rs::an_input_names_the_surface_where_a_person_wrote_it`<br>`adapters/kit/tests/render.rs::what_the_client_said_of_itself_is_told_and_no_more` | — | daimon: `tests/core_routes/journeys.py::J22 claude-agent-sdk: it is told where a person wrote and on what, and answers there only`<br>daimon: `tests/core_routes/journeys.py::J22 codex: it is told where a person wrote and on what, and answers there only`<br>daimon: `tests/core_routes/journeys.py::J22 acp-antigravity: it is told where a person wrote and on what, and answers there only`<br>daimon: `tests/core_routes/journeys.py::J22 acp-muse: it is told where a person wrote and on what, and answers there only` | shown | always | — | — |
| general-original-surface | Given an original arrives for the Integradora from any surface, when it reaches the general's console, then its "From:" client-surface line is present | Integradora | keep | P | core | `crates/daimon-core/tests/turn_deadline.rs::an_input_names_the_surface_where_a_person_wrote_it` | No test checks the From: client-surface line at the general (Integradora) console. | daimon: missing | missing | general | — | — |
| orig-visual | Given images, when attached, then ordered immutable images are retained for the turn | Integradora | keep | P | core | `tests/core_routes/kit_checks.py::K30 images reach Antigravity` | — | telegram: `tests/core_routes/kit_checks.py::K65 Claude is shown the pictures of a message`<br>telegram: `tests/core_routes/kit_checks.py::K66 Codex is shown the pictures of a message`<br>telegram: `tests/core_journeys/j_files_in.py::N1 a picture is downloaded once and goes with its message`<br>telegram: `tests/core_journeys/j_files_in.py::N9 the members of an album arrive`<br>telegram: `tests/core_journeys/j_files_in.py::N18 a file downloaded before is only ever those bytes` | shown | kind:media | — | — |
| orig-paired-human | Given a body, when originals arrive, then exactly one paired human authors them | Integradora | keep | P | core | `crates/daimon-entry/src/door.rs::only_this_user_reaches_the_door`<br>`crates/daimon-entry/src/door.rs::nothing_a_caller_says_makes_it_human_or_anothers` | — | telegram: `tests/core_journeys/j_files_in.py::N10 the files anyone sends in this conversation are read`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::D2 forged requests refused`<br>telegram: `tests/core_journeys/j_human_renew.py::R0-R3 the paired human renews the native session at rest, answered where asked` | shown | always | — | — |
| orig-integrator-stream | Given anything reaches a topic, when ingested, then one per-human stream row is written for the integrating conversation | Integradora | keep | P | core | — | — | miniapp: `tests/core_journeys/j_app_stream.py::S1 a moved topic's message and answer reach the Mini App`<br>miniapp: `tests/core_journeys/j_app_stream.py::S2 a Stop's interrupted turn reaches the stream`<br>miniapp: `tests/core_journeys/j_app_stream.py::S3 a restart adds nothing; a later turn follows in order`<br>miniapp: `tests/core_journeys/j_app_stream.py::S5 two entries with the same local ids each keep their topic, across restarts`<br>miniapp: `tests/core_journeys/j_app_stream.py::S6 an internal request and a part for another human are never copied`<br>miniapp: `tests/core_journeys/j_app_stream.py::S7 a topic without the paired human's binding gets no row`<br>miniapp: `tests/core_journeys/j_app_stream.py::S8 a retry in a later turn is its own status, not the refused turn`<br>miniapp: `tests/core_journeys/j_app_stream.py::S9 a notice on a turn completes nothing`<br>miniapp: `tests/core_journeys/j_app_stream.py::S10 a held message stays held after a turnless notice`<br>miniapp: `tests/core_journeys/j_app_stream.py::S11 a late steer: each done by its own answer; a restart replays with no conflict`<br>miniapp: `tests/core_journeys/j_app_stream.py::S12 only acknowledged replies; done once the whole answer is acknowledged`<br>web: `tests/core_journeys/j_app_stream.py::S3 a restart adds nothing; a later turn follows in order` | shown | surface:web, surface:miniapp | app_stream | — |
| orig-human-tasks | Given a native turn asks the human to do something, when recorded, then a durable human task is tracked until answered/cancelled | Integradora | keep | P | core | `crates/daimon-core/tests/commissions.rs::what_waits_for_the_person_waits_without_reminders_until_it_is_closed`<br>`crates/daimon-core/tests/commissions.rs::the_person_takes_one_off_and_the_next_turn_is_told_once`<br>`crates/daimon-core/tests/commissions.rs::a_stop_before_the_harness_reads_does_not_lose_what_was_taken_off`<br>`tests/core_routes/kit_checks.py::K101 codex: the report tool opens and closes what waits for the person, also across a restart`<br>`tests/core_routes/kit_checks.py::K101 claude-sdk: the report tool opens and closes what waits for the person, also across a restart` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::F4 in Telegram too, and the daimon learns it once with its next turn`<br>web: `tests/core_journeys/j_rewrite_entry.py::F3 the person takes off in the app what the daimon opened for them` | shown | always | — | — |
| orig-questions | Given a native question, when asked, then it is posted and the answer routed back without a new turn | Integradora | drop | P | core | — | — |
| orig-repetition-guard | Given a topic that keeps sending the same reply, when detected, then loops stop, human is told once and an alert raised | Integradora | drop | N | core | — | — |
| orig-lean-resume | Given a Muse session past the context threshold (other harnesses: #1822), when the next turn starts, then a fresh native session gets continuity text | Integradora | keep | N | core | `tests/core_routes/kit_checks.py::K43 a Muse session past the threshold goes on in a new one`<br>`adapters/acp-contract/tests/unit/muse.rs::the_seed_holds_the_checkpoint_the_goal_and_six_exchanges`<br>`adapters/acp-contract/tests/unit/muse.rs::a_lean_resume_is_remembered_under_the_id_the_core_knows` | The scenario on the production entry has not passed in CI yet. The old engine did it on Muse alone, and so does the new one: other harnesses are a later feature (#1822). | daimon: `tests/core_routes/journeys.py::J29 acp-muse: a session past the threshold goes on in a new one that knows the topic` | missing | always | — | — |
| orig-native-recovery | Given a turn cut by a crash, when the Gateway restarts, then native output is collected once and no input is replayed | Integradora | keep | P | core | `tests/core_journeys/j02_faults.py::J2 gateway_restart`<br>`tests/adapter_conformance/src/cases.rs::restart_recovers_late_outcome`<br>`crates/daimon-core/tests/turn_recovery.rs::the_conversation_goes_on_after_its_worker_died_in_a_turn` | No live case shows the output of the cut turn collected: in the scenarios a stand-in for the harness ends the turn alone. | telegram: `tests/core_routes/journeys.py::J2 claude-agent-sdk: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/journeys.py::J2 codex: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/journeys.py::J2 acp-antigravity: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/journeys.py::J2 acp-muse: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/topic_rows.py::N Claude: a turn the entry died in is collected once at the next start`<br>telegram: `tests/core_routes/topic_rows.py::N Codex: a turn the entry died in is collected once at the next start`<br>telegram: `tests/core_routes/topic_rows.py::N Antigravity: a turn the entry died in is collected once at the next start`<br>telegram: `tests/core_routes/topic_rows.py::N Muse: a turn the entry died in is collected once at the next start` | missing | always | — | — |
| orig-rollout-continuation | Given a portable turn cut by a Gateway replacement, when the new release starts, then one continuation is dispatched | #Refactor | keep | P | core | `tests/adapter_conformance/src/cases.rs::restart_keeps_a_healthy_turn` | Only a turn kept across a core restart is tested; no test dispatches exactly one continuation for a portable turn cut by a release replacement. | telegram: missing | missing | always | — | — |
| orig-handoff-ack | Given a handoff topic, when work arrives, then the first turn does the work (legacy preliminary ack resumes once) | Integradora | doubt | P | core | — | — |

### 4. Routing and foreground

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| route-integrator-general | Given the general conversation, when it decides, then it routes human originals to topics as an owner-local integrator | Integradora | keep | P | core | — | No new-core test has the general conversation route human originals to topics as an integrator. | telegram: missing | missing | general | — | — |
| route-general-delivery-claude | Given a Claude-served general, when integrator duties arrive (returns, heartbeat), then they enter as attributed next-turn inputs | Integradora | keep | P | core | `tests/core_routes/journeys.py::J6`<br>`tests/core_journeys/j06_attention.py::J6 heartbeat offered on schedule, settled once, never piled` | Heartbeats reach the general on the production entry; its other returns, and a Claude-served general, are not shown. | telegram: `tests/core_journeys/j_integradora_bridge.py::H heartbeat batch journaled, answered in the topic, reviewed once` | missing | general | — | — |
| route-direct-topic | Given a topic with interaction_direct, when the human writes, then the topic worker answers directly | Integradora | keep | P | core | `tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible`<br>`tests/core_routes/journeys.py::J11` | — | telegram: `tests/core_journeys/j_reactions.py::R1 received, incorporated, answered; typing while it works`<br>telegram: `tests/core_journeys/j_rewrite_entry.py::5 a long answer in parts within the limit` | shown | always | — | — |
| route-explicit-selection | Given the human picks a destination, when routing, then immutable routing instructions are reused | Integradora | keep | P | core | — | No new-core test reuses immutable routing instructions for a human-picked destination. | telegram: missing | missing | general | — | — |
| route-semantic | Given an untargeted original, when routing, then a semantic model proposes the topic | Integradora | doubt | P | core | — | — |
| route-static-targets | Given config interaction.targets / matrix_targets, when started, then destinations are listed | Integradora | drop | P | core | — | — |
| route-new-topic-harness | Given a topic seen for the first time, when it starts, then the owner default harness (claude) serves it | #Refactor | keep | P | core | — | No test serves a first-seen topic with the owner default harness (claude); the new core requires an explicit harness (f9_no_default_harness). | telegram: missing | missing | creation | — | — |
| route-attention-bound | Given many worker turns, when the integrator is busy, then top-level turns are bounded (max_active_workers=20) | Integradora | keep | P | core | — | No new-core test bounds concurrent top-level worker turns (max_active_workers). | telegram: missing | missing | general | — | — |
| route-foreground-resident | Given a portable harness, when a turn runs, then the worker runs as a supervised resident over JSONL, inside its conversation's permanent systemd unit (the old engine started one with systemd-run for each) | #Refactor | keep | P | core | `tests/core_routes/claude_checks.py::8 a killed supervisor leaves nothing`<br>`tests/core_routes/kit_checks.py::K22 nothing a dead worker or core left works beside the next worker` | — | owner: `tests/core_journeys/j_leases.py::L what a worker left is ended`<br>owner: `tests/core_journeys/j_unit.py::U1 one resident worker inside the unit of its conversation, which systemd starts again` | shown | always | — | — |
| route-topic-workspace | Given a topic, when it runs, then it works in its own permanent folder; migration moves idle topics | #Refactor | keep | P | core | `tests/core_routes/journeys.py::J8`<br>`tests/adapter_conformance/src/cases.rs::relocate_settles_only_when_confirmed`<br>`crates/daimon-core/tests/classes.rs::f8_relocation_needs_confirmation` | — | daimon: missing | missing | always | — | — |
| route-compaction-direction | Given a conversation, commissioned or not, whose harness compacts in the middle of its work, when the model goes on, then it has its goal and the files that direct it as they are then, whole up to a bound, or with its next prompt where the harness does not wait (Muse, Antigravity over its SDK), and a receipt says which and what of each file; Goose and Antigravity over ACP do not tell a compaction, and health says so | Integradora | keep | N | core | `crates/daimon-core/tests/direction.rs::each_compaction_gives_the_direction_of_now_back_at_once`<br>`crates/daimon-core/tests/direction.rs::a_compaction_nobody_answered_is_repaired_by_the_next_prompt`<br>`crates/daimon-core/tests/direction.rs::files_go_whole_and_the_receipt_says_of_each_what_was_given`<br>`crates/daimon-entry/tests/unit/direction.rs::the_files_are_read_at_each_use` | — | daimon: `tests/core_routes/direction_checks.py::D1 Claude has the direction of now back after a compaction, before its model goes on`<br>daimon: `tests/core_routes/direction_checks.py::D2 Codex has the direction of now back after a compaction, before its model goes on`<br>daimon: `tests/core_routes/direction_checks.py::D3 a commissioned conversation that compacts has its request and its role back`<br>daimon: `tests/core_routes/direction_checks.py::D5 Muse and Antigravity have the direction of now back with the next prompt after a compaction`<br>daimon: `tests/core_routes/direction_checks.py::D6 a session bound again is told what it was bound from and what directs it now` | shown | none | direction | — |
| route-private-projection | Given the Reports purpose, when invoked, then a fixed owner command (bitacora refresh) runs with exact revisions | Reports | doubt | P | core | — | — |
| route-topic-publications-secondary | Given an answer, when published, then a secondary projection exists for other surfaces without admitting input | Integradora | keep | P | core | `tests/core_routes/journeys.py::J11`<br>`crates/daimon-core/tests/classes.rs::f15_replies_before_projections`<br>`tests/core_routes/journeys.py::J13` | — | web: `tests/core_journeys/j_app_stream.py::S4 only the moved topic's session, never the old engine's sources`<br>web: `tests/core_journeys/j_app_stream.py::S21 what the app shows is never taken as input, by either engine` | shown | surface:web, surface:miniapp | app_stream | — |

### 5. Harness workers per kind

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| h-codex | Given a Codex-served topic, when a turn runs, then codex app-server executes it in the native thread | #Refactor | keep | N | core | `tests/core_routes/journeys.py::J3 codex: of two identical corrections, the one sent too late is submitted once next`<br>`tests/core_routes/kit_checks.py::K6 one of two identical corrections reached Codex: only that one is credited` | — | telegram: `tests/core_routes/kit_checks.py::K66 Codex is shown the pictures of a message`<br>telegram: `tests/core_routes/journeys.py::J2 codex: the production entry goes on after its worker is killed` | shown | harness:codex | — | — |
| h-codex-goals | Given a Codex topic, when /goal, then the native Codex goal loop runs | #Refactor | keep | N | core | `tests/core_routes/journeys.py::J5 codex: the native goal runner is held by the core`<br>`tests/core_routes/kit_checks.py::K3 an unconfirmed Codex goal pause is not synced and grants nothing` | — | telegram: missing | missing | goal+harness:codex | — | — |
| h-codex-session-profiles | Given config codex.session_profiles, when a topic starts, then its profile applies | #Refactor | drop | N | core | — | — |
| h-claude-sdk | Given a Claude topic, when a turn runs, then the Claude adapter, over the Agent SDK bridge (`adapters/claude-contract/agent-sdk-bridge.mjs`), runs it in one resident worker for the turns of the session | #Refactor | keep | N | core | `tests/core_routes/claude_checks.py::3 the final answer after an intermediate text, once`<br>`tests/core_routes/claude_checks.py::3 the answer in the result only, once`<br>`tests/core_routes/kit_checks.py::K72 Claude runs the owner's MCP servers and no other` | What the old engine's worker (`adapters/claude/gateway-worker.mjs`) does beyond that: no scenario on the production entry runs it or compares with it. | telegram: `tests/core_routes/journeys.py::J2 claude-agent-sdk: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/topic_rows.py::T Claude: a server that does not connect is told to the model each turn and once to the person`<br>telegram: `tests/core_routes/topic_rows.py::T Claude: a server slower than a new Claude waits is had by the same process`<br>telegram: `tests/core_routes/topic_rows.py::Q Claude: the subagents a quota cut stopped are named in the next prompt`<br>telegram: `tests/core_routes/topic_rows.py::V Claude: another version than the qualified one is one alert, and shows in /status and health`<br>telegram: `tests/core_routes/topic_rows.py::S Claude: /status tells the context used, the models and the commands` | missing | harness:claude | — | — |
| h-claude-console | Given a console-mode Claude topic, when a turn runs, then the resident Claude console runs it with hooks and statusline | #Refactor | transition | N | core | — | — |
| h-claude-code-mode | Given code-mode, when a Claude turn uses tools, then code-mode MCP worker runs them | #Refactor | drop | N | core | — | — |
| h-claude-seat-proxy | Given a Claude session, when it calls the provider, then the seat proxy enforces the selected slot even with stripped env | #Refactor | keep | P | core | `tests/core_routes/journeys.py::J15`<br>`tests/adapter_conformance/src/cases.rs::stripped_environment_and_version_change`<br>`tests/core_routes/pool_checks.py::no other way to pay reaches Claude` | — | owner: missing | missing | harness:claude | — | — |
| h-claude-pool-rotation | Given several Claude subscriptions, when a slot nears its window, then the broker selects another slot and can move the transcript so the same session resumes | SysOps | keep | P | core | `tests/core_routes/pool_checks.py::a turn refused before work runs once on another seat`<br>`tests/core_routes/pool_checks.py::a session keeps its seat, also across a restart`<br>`tests/core_routes/pool_checks.py::a goal goes on on another seat` | — | telegram: `tests/core_routes/journeys.py::J26 claude-agent-sdk: a message its account refuses is answered from another` | shown | harness:claude | — | — |
| h-antigravity | Given an Antigravity topic, when a turn runs, then the Antigravity worker (with provider gate) runs it | #Refactor | keep | N | core | `tests/core_routes/kit_checks.py::K26 Antigravity has its identity at system rank, also after a resume`<br>`tests/core_routes/kit_checks.py::K28 Antigravity's own turns are published once, with their owner or none`<br>`tests/core_routes/journeys.py::J19 acp-antigravity: background work survives an incoming turn` | No scenario observes the provider gate of the old Antigravity worker, nor what takes its place. | telegram: `tests/core_routes/journeys.py::J2 acp-antigravity: the production entry goes on after its worker is killed` | missing | harness:antigravity | — | — |
| h-antigravity-matrix | Given an Antigravity body over Matrix, when routed, then antigravity_matrix_foreground serves | #Refactor | drop | N | core | — | — |
| h-muse | Given a Muse topic, when a turn runs, then the Muse worker answers | #Refactor | keep | N | core | `tests/core_routes/kit_checks.py::K40 Muse has its identity at system rank and runs on the subscription only`<br>`tests/core_routes/kit_checks.py::K45 Muse's own turns are published once, and a prompt waits for their end`<br>`tests/core_routes/kit_checks.py::K44 images reach Muse and its workspace` | No turn of a real Muse has been seen on the new core (2026-12-23): the journey runs a simulated one. | telegram: `tests/core_routes/journeys.py::J2 acp-muse: the production entry goes on after its worker is killed` | missing | harness:muse | — | — |
| h-qwen | Given a Qwen topic, when a turn runs, then the ACP Qwen worker answers | #Refactor | drop | N | core | — | — |
| h-minimax | Given a MiniMax topic, when a turn runs, then the ACP MiniMax worker answers | #Refactor | drop | N | core | — | — |
| h-goose | Given a Goose topic, when a turn runs, then the ACP Goose worker answers; today the slot serves the deploy canary echo worker | SysOps | next-stage | N | core | — | — |
| h-acp-generic | Given any ACP agent, when configured, then gateway-worker.mjs bridges ACP frames, images, skills and memory | #Refactor | keep | P | core | `tests/core_routes/kit_checks.py::K30 images reach Antigravity`<br>`tests/core_routes/kit_checks.py::K31 the owner's MCP servers reach Antigravity, and no other's tools are allowed` | Frames and images are covered on ACP routes, but shared skills and memory bridging for a generic ACP agent are not tested. | telegram: missing | missing | harness:antigravity, harness:muse | — | — |
| h-standing-identity | Given a topic, when a turn starts, then the owner standing identity file is injected independent of history | #Refactor | keep | P | core | `tests/core_routes/journeys.py::J10`<br>`tests/core_routes/kit_checks.py::K54 a harness gets its owner's standing identity, the core its name`<br>`tests/core_routes/kit_checks.py::K54 a resumed Codex thread is told its new standing identity once` | — | daimon: `tests/core_routes/journeys.py::J22 claude-agent-sdk: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 codex: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 acp-antigravity: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 acp-muse: the production entry gives it its standing identity` | shown | always | — | — |
| h-continuity-seed | Given a topic moved to Claude from another harness, when its first Claude turn runs, then one continuity seed is given once | #Refactor | keep | P | core | `tests/core_routes/journeys.py::J8`<br>`crates/daimon-core/tests/invariants.rs::harness_change_keeps_continuity` | — | daimon: `tests/core_journeys/j_switch_harness.py::S1 switched to another harness and back, attributed, at rest, once`<br>daimon: `tests/core_routes/journeys.py::J24 claude-agent-sdk: a renewed session is given its seed once`<br>daimon: `tests/core_routes/journeys.py::J24 codex: a renewed session is given its seed once`<br>daimon: `tests/core_routes/journeys.py::J24 acp-antigravity: a renewed session is given its seed once`<br>daimon: `tests/core_routes/journeys.py::J24 acp-muse: a renewed session is given its seed once` | shown | always | — | — |
| h-model-activation-lineage | Given temporary Claude model / Codex project lineage, when used, then recorded | #Refactor | drop | P | core | — | — |
| h-claude-native-renewal | Given a Claude session to renew, when renewed, then predecessor turn and original are linked | #Refactor | doubt | P | core | — | — |
| h-native-account | Given a turn with a financial capability, when needed, then one host child owns it; model cannot choose account | #Refactor | doubt | P | core | — | — |
| h-home-publisher | Given a Codex thread, when it publishes, then a scoped Home publisher MCP tool is registered per topic | Homes | keep | P | core | `tests/core_routes/kit_checks.py::K13 a topic gets its own Home grant only`<br>`adapters/kit/tests/unit/servers.rs::memory_and_home_custody_check_the_binding` | — | daimon: `tests/core_routes/topic_rows.py::H Codex: a topic gets its own Home grant, another gets none` | shown | always | mcp:home | — |
| h-harness-admission | Given a turn, when dispatched, then the harness is resolved from the session binding, never a default | #Refactor | keep | P | core | `crates/daimon-core/tests/classes.rs::f9_no_default_harness`<br>`crates/daimon-core/tests/invariants.rs::identity_and_harness_are_checked_at_open`<br>`tests/adapter_conformance/src/cases.rs::stale_capability_after_select_harness` | — | telegram: `tests/core_journeys/j_switch_harness.py::S2 a start with no adapter for the bound harness is refused and switches nothing`<br>telegram: `tests/core_journeys/j_switch_harness.py::S1 switched to another harness and back, attributed, at rest, once` | shown | always | — | — |
| h-loop-guard-alerts | Given a Claude loop, when detected in the adapter, then an alert is raised | Alerts | transition | N | core | — | — |

### 6. Session requests, consultations, arbiter, topic creation

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| c-session-request | Given a topic needs another, when it calls session_request, then the target gets an attributed instruction and the result returns as context | Integradora | keep | P | core | `crates/daimon-entry/tests/unit/ingress.rs::a_session_request_is_attributed_to_the_asking_conversation`<br>`crates/daimon-entry/src/ledger.rs::an_answer_reaches_only_the_conversation_that_asked` | — | daimon: `tests/core_journeys/j_rewrite_entry.py::1 Integradora asks #Rewrite`<br>daimon: `tests/core_journeys/j_reverse_door.py::R1 #Rewrite asks a native topic: one request, one answer read once` | shown | requests | — | — |
| c-withdrawals | Given a request, when withdrawn or the caller stops, then the return is suppressed | Integradora | keep | P | core | `crates/daimon-engine-flag/tests/crosscheck.rs::a_withdrawal_before_the_first_admission_suppresses_the_effect`<br>`tests/core_journeys/j_flip_old.py::M4 cross-session: Alpha moves, then stops on the new core; Beta answers: suppressed, never read, also after a resume and restarts (r10 1)` | — | daimon: `tests/core_journeys/j_reverse_door.py::R4 a Stop while the answer is pending: kept, never read`<br>daimon: `tests/core_journeys/j_direct.py::D3 a Stop withdraws the request; the late answer is suppressed`<br>daimon: `tests/core_journeys/j_direct.py::D8 a conversation withdraws its running request by itself; the late answer is suppressed`<br>daimon: `tests/core_journeys/j_direct.py::D9 a conversation withdraws its waiting request: it never runs`<br>daimon: `tests/core_journeys/j_reverse_door.py::R8 the asker withdraws its request by itself: the late answer is never read, the old engine lets go`<br>daimon: `tests/core_journeys/j_reverse_door.py::R9 withdrawn while it waits behind a turn of the old engine: it never runs there` | shown | requests | — | — |
| c-holds | Given a retained handoff, when conditions are typed, then it is decided atomically without a model. The new core has the conditions on time, a unit's end, a file and another commission; not brought: the old engine's conditions on the target's capacity or idleness (0 uses in 1852 requests; its 12 holds waited 10 for another request and 2 for a time), nor the operator's release and cancel of a hold by hand (every hold expires, in 7 days if nobody says, and whoever asked withdraws it). A request to a busy topic waits for its next turn, and one its provider's quota refused is kept and tried again | Integradora | keep | P | core | `crates/daimon-core/tests/held.rs::one_that_follows_another_commission_waits_for_it_to_be_done`<br>`crates/daimon-core/tests/held.rs::one_that_expired_while_the_core_was_down_is_told_once` | — | daimon: `tests/core_journeys/j_held.py::H1 it is sent once when its time and file are there, with no turn of the asker`<br>daimon: `tests/core_journeys/j_held.py::H2 it follows another commission, or is told why it does not`<br>daimon: `tests/core_journeys/j_held.py::H3 one that expired is not sent and is told once, across restarts`<br>daimon: `tests/core_journeys/j_held.py::H4 withdrawn or stopped it is never sent` | shown | requests | ask_outside | — |
| c-arbiter | Given a consult-only arbiter topic (SabioGPT/SabioClaude), when consulted, then it answers once with quota accounting | Integradora | keep | P | core | `tests/core_journeys/j04_answers.py::J4 arbiter limited to one answer`<br>`crates/daimon-core/tests/chain_authority.rs::an_arbiter_request_limits_every_call_of_the_session`<br>`tests/core_journeys/j16_first_delivery.py::J16 the arbiter returns before the consulting turn ends (return steered)` | Arbiter quota accounting is not in the new core. | daimon: `tests/core_journeys/j_direct.py::D7 an arbiter answers once and forwards nothing` | missing | arbiter | — | — |
| c-consult-directions | Given two topics, when they consult both ways, then each gets exactly one return | Integradora | keep | P | core | `tests/core_routes/journeys.py::J4 claude-agent-sdk -> codex`<br>`tests/core_routes/journeys.py::J4 codex -> claude-agent-sdk`<br>`tests/adapter_conformance/src/cases.rs::consultation_one_owner_one_answer` | — | daimon: `tests/core_journeys/j_reverse_door.py::R7 a moved topic asks another through its door: the session asks, one answer`<br>daimon: `tests/core_journeys/j_rewrite_entry.py::1 Integradora asks #Rewrite`<br>daimon: `tests/core_journeys/j_direct.py::D5 two conversations ask each other at once, one return each` | shown | requests | — | — |
| c-creation-enrollment | Given a justified need, when the integrator creates a topic, then it is enrolled with its session | Integradora | keep | P | core | — | A turn creates a topic owned by the new core; its entry and session are still set up by hand. | daimon: `tests/core_journeys/j_topics.py::T1 a turn creates a topic owned by the new engine and is told its thread` | missing | creation | — | — |
| c-goal-delegation | Given an owner grant, when a session changes another's goal, then grant scope and revision are checked | Integradora | keep | R | core | — | No new-core test of owner grants letting one session change another's goal with scope/revision checks. | daimon: missing | missing | goal:other | — | — |
| c-conversation-requests | Given owner controls on native questions/approvals, when used, then exact decision receipts are kept | Integradora | doubt | P | core | — | — |
| c-agreements | Given a project work record, when work is handed, then open agreements are shown and record_add writes one | Integradora | keep | P | core | — | No new-core test of project work records, open agreements or record_add. | daimon: missing | missing | agreements | — | — |
| c-team-board | Given sessions of one human, when they claim tasks, then a team board records it | Integradora | drop | P | core | — | — |
| c-coordination-graph | Given retained coordination receipts, when read, then a graph projection is returned | Integradora | doubt | P | core | — | — |
| c-dialogue | Given conversational decisions, when the controller dispatches, then the retained original is selected | Integradora | doubt | P | core | — | — |

### 7. Goals, Stop, quota, pool

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| g-claude-native-goal | Given a Claude topic, when /goal or session_goal, then the goal goes on by itself and is seen, changed and cleared. The core's loop does it on every harness; lost with Claude's own /goal: Claude itself checking the condition after each iteration, inside one open turn | Integradora | keep | P | core | `tests/adapter_conformance/src/cases.rs::goal_continues_while_progressing`<br>`tests/core_routes/journeys.py::J16 claude-agent-sdk: a goal waits for its background work, which wakes it`<br>`tests/core_routes/pool_checks.py::a goal goes on on another seat` | — | telegram: `tests/core_routes/journeys.py::J27 claude-agent-sdk: a goal the person types goes on by itself until they clear it` | shown | goal+harness:claude | — | — |
| g-gateway-goal-loop | Given a portable harness without native goals, when a goal is set, then Gateway admits one continuation per completed turn until done | Integradora | keep | P | core | `tests/core_journeys/j05_j07_goals_stop.py::J5 goals inside and outside a turn`<br>`tests/adapter_conformance/src/cases.rs::goal_continues_while_progressing`<br>`crates/daimon-core/tests/goal_resume.rs::a_harness_without_a_native_goal_gets_one_continuation_per_completed_turn`<br>`crates/daimon-core/tests/goal_resume.rs::the_loop_brake_ends_the_core_s_own_loop`<br>`crates/daimon-core/tests/loop_brake.rs::a_chain_that_feeds_itself_is_paused_on_a_harness_without_goals`<br>`crates/daimon-core/tests/goal_resume.rs::an_old_goal_nobody_ran_starts_only_when_somebody_resumes_it` | — | telegram: `tests/core_journeys/j_goal_resume.py::G1 an active goal goes on after the entry restarts, with no message`<br>telegram: `tests/core_routes/topic_rows.py::L Antigravity: a goal gets one turn after each completed one, until the brake or its end`<br>telegram: `tests/core_routes/topic_rows.py::L Muse: a goal gets one turn after each completed one, until the brake or its end` | shown | goal | — | — |
| g-session-self-goal | Given a session, when it calls session_goal, then it sets/pauses/completes its own or (scoped) another topic's goal (once somebody else wrote there, another topic's only after the person writes there again: a `/goal` is not enough) | Integradora | keep | P | core | `tests/core_journeys/j05_j07_goals_stop.py::J5 goals inside and outside a turn`<br>`tests/adapter_conformance/src/cases.rs::controller_outside_turn`<br>`crates/daimon-core/tests/classes.rs::f6_controller_outside_turns`<br>`crates/daimon-core/tests/topic_goal.rs::what_a_person_paused_or_stopped_stays` | — | daimon: `tests/core_journeys/j_goal_resume.py::G1 an active goal goes on after the entry restarts, with no message`<br>daimon: `tests/core_journeys/j_topic_goal.py::T1 on the person's word a topic sets, pauses, resumes and completes another's goal`<br>daimon: `tests/core_journeys/j_topic_goal.py::T2 with no person behind it any topic does as itself, unless the person restricted it`<br>daimon: `tests/core_journeys/j_topic_goal.py::T3 a goal the person paused stays, and the way out is told`<br>daimon: `tests/core_journeys/j_topic_goal.py::T5 on a stranger's words no topic changes a goal, nor does one asked for them` | shown | goal | ask_outside | — |
| g-integrator-goal-controls | Given the integrator, when it interprets a goal request, then control intents with receipts are retained | Integradora | keep | P | core | `tests/core_journeys/j_flip.py::M4 journal controls: same implementation as direct, pending after a failure, once after a crash past the effect`<br>`tests/core_journeys/j_flip.py::M4 a /goal applied from the journal is not applied again when Telegram redelivers it` | Journaled controls are applied once with receipts, but there is no test of the integrator turning a goal request into control intents. | telegram: missing | missing | goal:other | — | — |
| g-goal-recovery | Given native goal failures, when observed, then evidence is recorded and alerts sent after 600 s | Alerts | doubt | P | core | — | — |
| g-goal-retries | Given a failed goal control, when scheduled, then it is retried | Integradora | drop | P | core | — | — |
| s-stop-global | Given the human orders a global Stop, when issued, then every conversation stops for a window | Integradora | keep | R | core | — | Only per-conversation Stop is tested (f4_stop_is_per_conversation asserts that); there is no global Stop of every conversation for a window. | telegram: missing | missing | none | — | 2026-12-10 telegram:138931 used |
| s-stop-epochs | Given a stop, when admitting originals, then a global epoch is captured per input | Integradora | drop | P | core | — | — |
| q-quota-notice | Given a provider refuses for quota, when the turn fails, then the topic shows a plain quota notice and waits | Integradora | keep | P | core | `tests/core_journeys/j02_faults.py::J2 quota_refusal`<br>`crates/daimon-core/tests/forward_port.rs::the_notice_of_a_refusal_names_the_reset_for_a_person`<br>`tests/core_routes/pool_checks.py::the person hears once and the message waits` | — | telegram: `tests/core_journeys/j_reactions.py::R2 a quota refusal shows held`<br>telegram: `tests/core_journeys/j_everyday.py::E4 a quota refusal says why and when, and the message goes by itself after it` | shown | always | — | — |
| q-quota-resume | Given a topic that waits for its quota, when quota returns, then it resumes by itself (every topic, with no list of them) | Integradora | keep | P | core | `crates/daimon-core/tests/forward_port.rs::a_refusal_with_a_reset_time_waits_for_it`<br>`tests/core_routes/pool_checks.py::no seat left: the earliest reset, then it runs`<br>`tests/core_routes/journeys.py::J12` | — | telegram: `tests/core_journeys/j_everyday.py::E4 a quota refusal says why and when, and the message goes by itself after it` | shown | always | — | — |
| q-general-quota-codex | Given a Codex general refused at usage limit, when refused, then it waits for Codex | Integradora | drop | P | core | — | — |
| q-provider-fallback | Given quota, when exhausted, then the topic moves to another provider | Integradora | drop | P | core | — | — |

### 8. Heartbeat, lanes, alerts, supervision

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| hb-producer | Given the heartbeat window, when it fires, then a model-free producer collects attention items into the native-return journal | Integradora | keep | P | core | `tests/core_journeys/j06_attention.py::J6 heartbeat offered on schedule, settled once, never piled`<br>`tests/core_journeys/j06_attention.py::J6 F1: a stop holds heartbeats without piling them; others go on`<br>`tests/core_routes/journeys.py::J6` | The old Gateway is still the producer; the new core has none of its own. | telegram: `tests/core_journeys/j_integradora_bridge.py::H heartbeat batch journaled, answered in the topic, reviewed once` | missing | general | — | — |
| hb-lane-messaging | Given Matrix inbox/mailbox items, when the messaging lane is active, then they reach the integrator | Integradora | keep | P | core | `tests/core_journeys/j06_attention.py::J6 alert, inbox and mailbox each settled once (duplicates not queued)` | Inbox/mailbox items are injected through the test entry's attention API; no Matrix messaging lane feeding the integrator is tested. | telegram: missing | missing | matrix | — | — |
| hb-lane-reports | Given selected owner reports, when the reports lane runs, then report sources join the producer | Reports | keep | P | core | — | No new-core test of a reports lane or owner report sources joining the producer. | telegram: missing | missing | general | — | — |
| hb-lane-workflow-returns | Given workflow returns, when the lane runs, then they are delivered | Integradora | drop | P | core | — | — |
| hb-lane-session-progress | Given session progress, when the lane runs, then progress items are surfaced | Integradora | doubt | P | core | — | — |
| hb-lanes-unimplemented | Given lanes sensory/issues/tasks/bitacora, when activated, then they report unsupported | Integradora | drop | P | core | — | — |
| hb-readiness-resources | Given a heartbeat, when it checks readiness and resources, then conserved allocation is kept | Integradora | doubt | P | core | — | — |
| hb-sysops-window | Given ITACA, when sysops and window renewal run, then host checks feed attention | SysOps | doubt | P | core | — | — |
| al-silence-circuit | Given a topic failing repeatedly, when the streak passes threshold, then its circuit opens and automatic rounds are withheld | Alerts | keep | P | core | `crates/daimon-core/tests/turn_recovery.rs::a_session_that_does_not_open_is_tried_again_and_told_once`<br>`crates/daimon-core/tests/loop_brake.rs::a_streak_of_failed_turns_holds_the_automatic_ones_until_a_person_writes` | — | owner: `tests/core_journeys/j_entry_alerts.py::A13 a streak of failed turns holds the automatic rounds, tells the person once, and their message lets go`<br>owner: `tests/core_journeys/j_entry_alerts.py::A14 held for failed turns, it tries one thing now and then and goes on by itself; never under a Stop` | shown | always | alerts | — |
| al-turn-failure-guard | Given consecutive failed turns, when an episode opens, then one Alerts incident and one notice to the human | Alerts | keep | P | core | `crates/daimon-core/tests/turn_recovery.rs::a_worker_that_ends_before_it_opens_counts_as_a_failure`<br>`crates/daimon-core/tests/turn_recovery.rs::a_session_that_does_not_open_is_tried_again_and_told_once` | — | telegram: `tests/core_journeys/j_entry_alerts.py::A1 a failure streak opens and resolves one incident; the general is told each stage`<br>telegram: `tests/core_journeys/j_entry_alerts.py::A2 a refused open is offered again unchanged; no resolution before it; restarts open nothing`<br>telegram: `tests/core_routes/topic_rows.py::F a failure streak is told once to the person, and its end` | shown | always | alerts | — |
| al-topic-failure-to-general | Given a topic whose console cannot start, when it fails, then the general conversation is told once per episode and on resolution | Integradora | keep | P | core | `crates/daimon-core/tests/turn_recovery.rs::an_adapter_that_does_not_start_is_told`<br>`crates/daimon-core/tests/turn_recovery.rs::a_session_that_does_not_open_is_tried_again_and_told_once` | — | telegram: `tests/core_journeys/j_entry_alerts.py::A1 a failure streak opens and resolves one incident; the general is told each stage`<br>telegram: `tests/core_journeys/j_entry_alerts.py::A3 a general on the new core gets the alert through its journal`<br>telegram: `tests/core_journeys/j_entry_alerts.py::A10 a session that does not open is one incident, told to the general, until one opens` | shown | always | alerts, alerts.general | — |
| al-identity-alerts | Given an invalid standing identity file, when a turn reads it, then Alerts and the general are told, and again when valid | Alerts | keep | P | core | `crates/daimon-entry/src/identity.rs::an_invalid_revision_serves_the_last_valid_one_and_is_told_once` | — | telegram: `tests/core_routes/kit_checks.py::K54 an invalid standing identity holds nothing and is told once`<br>telegram: `tests/core_journeys/j_entry_alerts.py::A7 a start refused for the identity opens its incident first, and tells the general`<br>telegram: `tests/core_journeys/j_entry_alerts.py::A11 an identity no longer valid: it goes on, all are told once, and once when valid` | shown | always | alerts, alerts.general | — |
| al-alerts-repair | Given a Matrix alerts repair task, when invoked, then the owner repair command runs with exact revisions | Alerts | doubt | P | core | — | — |
| al-scoped-maintenance | Given owner maintenance, when paused/restored, then a finite attributed journal guards it | SysOps | keep | P | core | — | No new-core test of owner maintenance pause/restore with a finite attributed journal. | owner: missing | missing | none | — | — |
| al-supervision-projection | Given supervision, when written, then a JSON projection is exported for dashboards | SysOps | doubt | P | core | — | — |

### 9. Workflows, Nexus, observer, summaries, live context

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| wf-workflows | Given the integrator fans work to topics, when returns arrive, then a workflow tracks progression | Integradora | drop | P | core | — | — |
| wf-native-returns | Given routed/foreground/context returns, when collected, then they return as attributed native context | Integradora | keep | P | core | `tests/core_journeys/j04_answers.py::J4 consultation return after the initial turn closed`<br>`tests/core_journeys/j06_attention.py::J6 terminal recovery: a return in flight survives a restart, not replayed`<br>`crates/daimon-core/tests/invariants.rs::return_carries_corrections_but_no_private_message` | Consultation and attention returns are covered; routed/foreground/context workflow returns as such are not. | daimon: `tests/core_journeys/j_unattended_asks.py::U6 the answer comes after the check date: it returns, read once` | missing | workflow | — | — |
| nx-nexus-route | Given a Nexus table, when launched, then a Mini App request runs in the topic worker | Integradora | drop | P | core | — | — |
| nx-input-perspective | Given an original, when queued and dispatched later, then its captured speaker/topic is rechecked | Integradora | keep | P | core | — | No new-core test that a queued original's captured speaker/topic is checked again when it is dispatched later. | daimon: missing | missing | general | — | — |
| ob-observer | Given a source-scoped observation, when run, then a bounded semantic snapshot is committed | Integradora | doubt | P | core | — | — |
| ob-cards-activity | Given activity, when it changes, then observer cards / activity summaries are updated | Integradora | doubt | P | core | — | — |
| ob-live-context | Given a voice dialogue, when spoken, then a bounded language projection is kept and can return context | Voice | keep | P | core | — | No new-core test of voice-dialogue live context or a bounded language projection. | voice: missing | missing | surface:voice | — | — |
| ob-presentation | Given text/audio presentation, when requested, then canonical read-only sources are served | Integradora | doubt | P | core | — | — |
| ob-ascii | Given a receiver selects it, when rendering, then per-being ASCII vocabulary is used | Integradora | doubt | P | core | — | — |
| ob-tribu-socket | Given the old Tribu attention socket, when a client connects, then admission per message | Matrix | drop | P | core | — | — |

### 10. Matrix, web and owner API

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| mx-inbox | Given peers write to the daimon, when the owner host inbox page is read, then items are retained before the cursor advances | Matrix | keep | P | core | `tests/core_journeys/j06_attention.py::J6 alert, inbox and mailbox each settled once (duplicates not queued)`<br>`crates/daimon-entry/tests/unit/ingress.rs::no_answer_from_the_host_leaves_the_item_pending` | Items are deduplicated and kept pending until applied; reading the owner host inbox page and its cursor is not tested on the new core. | matrix: `tests/core_journeys/j_integradora_bridge.py::T Tribu request journaled once and answered in the topic` | missing | matrix | — | — |
| mx-response | Given a peer original, when the native SDK decides, then one bounded disposition/response per original | Matrix | keep | P | core | — | No new-core test of peer originals getting one bounded disposition/response. | matrix: missing | missing | matrix | — | — |
| mx-requests | Given cross-body /we requests, when submitted, then they are retained with correlation | Matrix | keep | P | core | — | No new-core test of cross-body /we requests kept with correlation. | matrix: missing | missing | matrix | — | — |
| mx-publication | Given a conversation publication, when committed, then it is signed and published to the tribe | Matrix | keep | P | core | `crates/daimon-entry/tests/unit/publication.rs::a_stop_between_the_read_and_the_write_is_never_passed`<br>`crates/daimon-entry/tests/unit/publication.rs::a_stop_pending_at_start_comes_first`<br>`crates/daimon-entry/tests/unit/publication.rs::a_handover_between_the_read_and_the_write_is_never_passed`<br>`crates/daimon-entry/tests/unit/publication.rs::a_renewal_between_the_read_and_the_write_binds_the_new_session`<br>`crates/daimon-entry/tests/unit/publication.rs::a_publication_hold_keeps_admission_closed_after_the_lease_expires` | The Matrix body's installation must point its owner socket at the entry's `publication_socket` when the conversation moves; publications retained by the old engine before the move stay in its store. | matrix: `tests/core_journeys/j_publication.py::P1 a commit is signed, repeated, inspected, acknowledged and listed`<br>matrix: `tests/core_journeys/j_publication.py::P2 a Stop pauses new publications, not repeats`<br>matrix: `tests/core_journeys/j_publication.py::P3 a restart keeps the journal; a conflict is refused`<br>matrix: `tests/core_journeys/j_publication.py::P5 a publication hold holds across releases until its cutover releases it` | missing | publication | matrix_publication, publication_socket | — |
| mx-distribution | Given peer mail or replies, when queued, then distribution jobs deliver them | Matrix | keep | P | core | — | No new-core test of distribution jobs for peer mail or replies. | matrix: missing | missing | matrix | — | — |
| mx-members | Given signed tribe membership, when resolving destinations, then live admissions are used | Matrix | keep | P | core | — | Reachability comes from configured set_reachable (f7), not signed tribe membership; there is no membership test. | matrix: missing | missing | matrix | — | — |
| mx-body-status | Given a turn start, when the Matrix body is checked, then the turn proceeds with a verified binding | Matrix | keep | P | core | `tests/core_routes/journeys.py::J9`<br>`crates/daimon-core/tests/m3_findings.rs::f11_renewed_binding_serves_again`<br>`crates/daimon-core/tests/classes.rs::f11_module_never_on_the_critical_path` | — | daimon: missing | missing | matrix | — | — |
| web-conversation-api | Given the DaimonApp web client, when the human writes, reads history or uploads files, then authenticated HTTP endpoints serve it | DaimonApp | keep | P | core | `tests/core_journeys/j16_first_delivery.py::J16 first delivery through DaimonApp, Telegram disabled`<br>`tests/core_routes/journeys.py::J11`<br>`tests/core_journeys/j_flip_old.py::M4 a real DaimonApp send while the new core owns the entry conversation, and back` | — | web: `tests/core_journeys/j_integradora_bridge.py::W DaimonApp submission answered in the app through the Gateway`<br>web: `tests/core_journeys/j_rewrite_entry.py::W DaimonApp with pictures, their points and a file to a topic, from the person alone`<br>web: `tests/core_journeys/j_rewrite_entry.py::W a file the Gateway lost is told to the person, or named in the message` | shown | surface:web | — | — |
| web-voice-live | Given web live voice, when the human speaks, then a single live voice session yields attributed originals | Voice | doubt | P | core | — | — |
| owner-socket | Given the owner, when using the owner socket / session_control, then sessions are listed, bound, repaired, cd-ed. In the new core by its operator controls (`daimon-entry sessions`, `bind`, `cd`), one conversation per entry; bound is an earlier session of the same conversation, at rest and with no goal set. Not brought: adopting a native session the conversation never had (the old engine did it once), since another writer may hold it; such a session comes in by a move | SysOps | keep | P | core | `tests/core_routes/journeys.py::J8`<br>`crates/daimon-core/tests/bind_session.rs::it_goes_on_in_the_earlier_native_session_and_back` | — | owner: `tests/core_journeys/j_sessions.py::O1 the owner lists the sessions: ids, states and counts, by the secret only`<br>owner: `tests/core_journeys/j_sessions.py::O2 a session moves to another directory, at rest, and stays there`<br>owner: `tests/core_journeys/j_sessions.py::O3 an earlier session is bound again, and the change undone`<br>owner: `tests/core_journeys/j_sessions.py::O4 what cannot be bound changes nothing` | shown | always | — | — |
| owner-controller-tools | Given a native session, when it calls interaction_controller / session_request / session_goal tools, then owner-scoped operations run | Integradora | keep | P | core | `tests/adapter_conformance/src/cases.rs::controller_outside_turn`<br>`crates/daimon-core/tests/classes.rs::f6_controller_outside_turns` | — | daimon: `tests/core_journeys/j_rewrite_entry.py::D1 a request through the door, its answer whole and once`<br>daimon: `tests/core_journeys/j_direct.py::D1 a goal turn consults another conversation of the engine directly`<br>daimon: `tests/core_journeys/j_topics.py::T1 a turn creates a topic owned by the new engine and is told its thread`<br>daimon: `tests/core_journeys/j_switch_harness.py::S3 an active goal is switched with its next continuation and goes on there`<br>daimon: `tests/core_routes/topic_rows.py::C Claude: its session asks another conversation and rules its own goal`<br>daimon: `tests/core_routes/topic_rows.py::C Codex: its session asks another conversation and rules its own goal`<br>daimon: `tests/core_routes/topic_rows.py::C Antigravity: its session asks another conversation and rules its own goal`<br>daimon: `tests/core_routes/topic_rows.py::C Muse: its session asks another conversation and rules its own goal` | shown | always | — | — |
| owner-instance-lease | Given two Gateway processes, when starting, then one writer holds the store; takeover is fast on departure | SysOps | keep | P | core | `crates/daimon-core/tests/lease.rs::the_reaper_never_ends_what_a_takeover_just_started`<br>`tests/core_routes/kit_checks.py::K1 a second worker waits for the owner before taking its hooks` | — | owner: `tests/core_journeys/j_rewrite_entry.py::3 one writer per key; another topic untouched`<br>owner: `tests/core_journeys/j_everyday.py::E5 the next entry serves at once when one is gone` | shown | always | — | — |
| owner-audit-log | Given owner-visible actions, when they happen, then an audit row is written | SysOps | keep | P | core | — | — | owner: `tests/core_journeys/j_everyday.py::E7 a Stop, a Resume, a goal and a renewal leave a dated record of who gave them` | shown | always | — | — |

### 11. Transition-only items (engine flag, R2/R3, M5 tools, one-shot migrations)

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| tr-engine-flag | Given [engine_flag], when any entry point admits, then the owning engine is resolved per conversation and foreign items go to the journal | #Rewrite | transition | N | core | — | — |
| tr-flag-obligations | Given a consultation from the new core, when the old turn answers, then one ledger event is emitted | #Rewrite | transition | N | core | — | — |
| tr-r2-move | Given a conversation on old, when R2 runs, then export/verify, hold and flip to new | #Rewrite | transition | N | core | — | — |
| tr-r3-rollback | Given a moved conversation, when R3 runs, then it flips back to the old engine | #Rewrite | transition | N | core | — | — |
| tr-continuity-export | Given a conversation, when export/verify/restore, then C1-C12 state is bundled and checked | #Rewrite | transition | N | core | — | — |
| tr-continuity-bridge | Given exported state, when bridged, then the new core imports it | #Rewrite | transition | N | core | — | — |
| tr-test-entry | Given M4/M5 journeys, when run, then a test entry hosts the new core | #Rewrite | transition | N | core | — | — |
| tr-telegram-relay | Given the #Rewrite entry, when it answers, then scripts/m5/telegram_relay.py posts on Telegram | #Rewrite | transition | N | core | — | — |
| tr-engine-history-seed | Given a flip, when the engine changes, then an engine_history continuity seed is written | #Rewrite | transition | N | core | — | — |
| tr-workspace-migration-oneshot | Given legacy topics without own folders, when migrated, then they get a permanent workspace | #Refactor | transition | N | core | — | — |
| tr-retired-fallback-closeout | Given open provider fallbacks, when closed out, then topics return to their provider | #Refactor | transition | N | core | — | — |
| tr-handoff-ack-legacy | Given a preliminary acknowledgement from older releases, when resumed, then it resumes once | #Refactor | transition | N | core | — | — |
| tr-project-checkpoint-shadow | Given shadow project links, when recorded, then checkpoints are stored in Gateway | #Refactor | transition | N | core | — | — |
| tr-m5-preflight-tools | Given an M5 move, when preflight/prepare-r2/status run, then ledger and holds are checked | #Rewrite | transition | N | core | — | — |

## B. Satellites around the Gateway

### 1. DaimonApp web app (dashboard) and Telegram Mini App

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| app-sessions-miniapp | Given an owner in Telegram, when they open the sessions Mini App, then they see and pick their conversations | DaimonApp | keep | P | ecosystem | — | — |
| app-conversation-surface | Given a session, when the human types in DaimonApp, then the message reaches the native conversation and the reply streams back | DaimonApp | keep | P | ecosystem | — | — |
| app-home-auth | Given a paired human, when they sign in through the Home, then owner access is granted only to their pair | Homes / access | keep | P | ecosystem | — | — |
| app-files | Given a conversation, when files are attached or produced, then they are listed and downloadable | DaimonApp | keep | P | ecosystem | — | — |
| app-alert-cards | Given open incidents, when the human opens the app, then alert cards and notices show with ack | Alerts | keep | P | ecosystem | — | — |
| app-coordination-graph | Given encargos between conversations, when viewed, then the coordination graph shows task lifecycle | Gateway coordination | doubt | P | ecosystem | — | — |
| app-session-workspace | Given a project topic, when opened, then its workspace binding and files show | DaimonApp | keep | P | ecosystem | — | — |
| app-heartbeat-view | Given heartbeat reports, when viewed, then live status shows | DaimonApp | doubt | P | ecosystem | — | — |
| app-computer-health | Given an authorized host, when the human asks, then CPU, disk and service health report | SysOps | keep | P | ecosystem | — | — |
| app-traffic-meter | Given the local Bot API, when traffic flows, then a private metadata meter counts it | Telegram ops | doubt | P | ecosystem | — | — |
| app-integrator-stream | Given the Integradora, when it starts, then its stream and controls show in the app | Integradora | keep | P | ecosystem | — | — |
| app-menu-attention | Given pending human requests, when the human opens the menu, then attention items are counted | DaimonApp | keep | P | ecosystem | — | — |
| app-session-brief | Given a long session, when opened, then a brief summary shows | DaimonApp | doubt | P | ecosystem | — | — |
| app-telegram-split | Given a long reply, when sent to Telegram, then it is split into valid messages | Telegram | keep | P | ecosystem | — | — |
| app-school-mission | Given the children school, when a mission is hosted, then progress views update | Children | doubt | P | ecosystem | — | — |
| app-media-retention | Given stored media, when it ages out, then it is removed under policy | Storage | keep | P | ecosystem | — | — |
| app-client-build | Given a new release, when built, then web client assets are packaged | Release | keep | P | ecosystem | — | — |
| app-gateway-client-api | Given the Gateway, when the app calls it, then it uses the client API v1 | Gateway | keep | P | ecosystem | — | — |

### 2. TeleDaimon (Telegram bot side)

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| td-transport | Given a Telegram update, when it arrives, then TeleDaimon passes it to the Gateway and posts replies | TeleDaimon | keep | P | ecosystem | — | — |
| td-gateway-unit | Given a Telegram human conversation, when served, then the Gateway runs it on its native harness | Gateway | keep | P | ecosystem | — | — |
| td-activity | Given running native turns, when active, then a compact typing/activity indicator shows in Telegram | TeleDaimon | keep | P | ecosystem | — | — |
| td-local-bot-api | Given a large attachment, when sent, then the local Bot API receives it beyond the cloud limit | Telegram ops | keep | P | ecosystem | — | — |
| td-voice-intake | Given a voice note, when it arrives, then ASR (Groq profile "previous") transcribes it, or clips over 120 s pass through as an attachment to Claude | Voice | keep | P | ecosystem | — | — |
| td-reactions | Given a reaction on a message, when captured, then it is recorded for the turn | TeleDaimon | doubt | P | ecosystem | — | — |
| td-dm132-mirror | Given an approved Matrix thread, when mirrored, then it posts to Tribu | Matrix | drop | P | ecosystem | — | — |
| td-hermes-gateway | Given the old Hermes agent, when started, then it bridges messaging | legacy | drop | P | ecosystem | — | — |

### 3. Voice, speech, live and sonic

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| voice-live-openai | Given DaimonApp voice mode, when the human speaks, then OpenAI realtime runs the live dialogue tied to the native session | Voice | doubt | P | ecosystem | — | — |
| voice-native | Given a native harness, when voice is on, then native voice, captions and foreground run | Voice | doubt | P | ecosystem | — | — |
| voice-codex | Given a Codex session, when voice is used, then Codex voice with history runs | Voice | doubt | P | ecosystem | — | — |
| voice-qwen-dialogue | Given Qwen, when used for dialogue, then responses are spoken | Voice | doubt | P | ecosystem | — | — |
| voice-speech-tts | Given a reply, when the human asks to listen, then TTS renders it | Voice | keep | P | ecosystem | — | — |
| voice-turn-detection | Given continuous voice, when the human stops, then the turn end is detected (Silero VAD) | Voice | keep | P | ecosystem | — | — |
| voice-transcription | Given audio, when transcribed, then live or file transcription returns text | Voice | keep | P | ecosystem | — | — |
| voice-admission | Given a voice request, when admitted, then quota and policy are checked | Voice | keep | P | ecosystem | — | — |
| voice-studio | Given an avatar, when the voice studio runs, then batches render and preview | Avatar | doubt | P | ecosystem | — | — |
| voice-sonic | Given an expression, when played, then sonic cues sound | Avatar | doubt | P | ecosystem | — | — |
| voice-stable-qualify | Given voice qualification, when run, then stable815 is qualified | Voice | drop | P | ecosystem | — | — |

### 4. Avatar, companion and visual

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| avatar-workshop | Given an avatar, when the workshop is opened, then ASCII/raster avatars are authored with provenance | Avatar | keep | P | ecosystem | — | — |
| avatar-shared-updates | Given the selected maintainer, when a new workshop release is qualified, then it propagates | Avatar | keep | P | ecosystem | — | — |
| avatar-mission | Given an avatar mission, when started, then the avatar acts in the app | Avatar | doubt | P | ecosystem | — | — |
| companion | Given a companion device, when connected, then it speaks for the daimon | Companion | doubt | P | ecosystem | — | — |
| visual-reference | Given an image, when sent, then the visual receiver stores and shows it | DaimonApp | doubt | P | ecosystem | — | — |
| nexus-operator | Given Telegram encounters, when Nexus is used, then narrated reports and a living record are built | Nexus | doubt | P | ecosystem | — | — |

### 5. Clients and modules

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| client-android | Given an Android phone, when the native app runs, then it reaches Interaction | Clients | doubt | P | ecosystem | — | — |
| client-ios | Given an iPhone, when the native app runs, then it reaches Interaction | Clients | doubt | P | ecosystem | — | — |
| module-attention | Given requests and waits, when computed, then the attention module exposes counts | DaimonApp | keep | P | ecosystem | — | — |

### 6. Adapters, identity-first and Claude pool

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| adapter-claude | Given a Claude topic, when a turn runs, then the Claude Code adapter drives it | Gateway harness | keep | N | core | `tests/core_routes/claude_checks.py::3 the answer in the result only, once`<br>`tests/core_routes/claude_checks.py::1 a Stop written with its prompt`<br>`tests/core_routes/kit_checks.py::K72 Claude runs the owner's MCP servers and no other` | — | telegram: `tests/core_routes/journeys.py::J2 claude-agent-sdk: the production entry goes on after its worker is killed` | shown | harness:claude | — | — |
| adapter-codex | Given a Codex topic, when a turn runs, then the Codex adapter drives it | Gateway harness | keep | N | core | `tests/core_routes/journeys.py::J5 codex: the native goal runner is held by the core`<br>`tests/core_routes/kit_checks.py::K5 a steer after the native end is declined and the outcome is kept`<br>`tests/core_routes/kit_checks.py::K9 the owner's MCP servers reach Codex, the rest are left out` | — | telegram: `tests/core_routes/journeys.py::J2 codex: the production entry goes on after its worker is killed` | shown | harness:codex | — | — |
| adapter-acp | Given an Antigravity or Muse topic, when a turn runs, then the ACP adapter (adapters/acp-contract) drives it, with the owner's MCP servers and the standing identity | Gateway harness | keep | N | core | `tests/core_routes/kit_checks.py::K31 the owner's MCP servers reach Antigravity, and no other's tools are allowed`<br>`tests/core_routes/kit_checks.py::K41 the owner's MCP servers reach Muse, and no others` | The owner's plugins (shared skills) are tested for Claude only (K74), not for Antigravity or Muse. | telegram: `tests/core_routes/journeys.py::J2 acp-antigravity: the production entry goes on after its worker is killed`<br>telegram: `tests/core_routes/journeys.py::J2 acp-muse: the production entry goes on after its worker is killed` | missing | harness:antigravity, harness:muse | — | — |
| adapter-antigravity | Given Antigravity, when a turn runs, then the adapter drives it | Gateway harness | drop | N | core | — | — |
| adapter-muse | Given Muse, when a turn runs, then the adapter drives it | Gateway harness | keep | N | core | `tests/core_routes/kit_checks.py::K40 Muse has its identity at system rank and runs on the subscription only`<br>`tests/core_routes/kit_checks.py::K45 Muse's own turns are published once, and a prompt waits for their end`<br>`tests/core_routes/kit_checks.py::K42 Muse's quota refusal is told with its reset only when nothing ran` | No turn of a real Muse has been seen on the new core (2026-12-23): the journey runs a simulated one. | telegram: `tests/core_routes/journeys.py::J2 acp-muse: the production entry goes on after its worker is killed` | missing | harness:muse | — | — |
| adapter-home-kit | Given Home and kit adapters, when used, then the harness reaches the Home and shared kit | Homes | doubt | P | core | — | — |
| adapter-reference | Given tests, when journeys run, then the reference adapter simulates a harness | Core | keep | P | core | `tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible`<br>`tests/adapter_conformance/src/cases.rs::two_phase_submit` | — | owner: `tests/core_journeys/j_rewrite_entry.py::D1 a request through the door, its answer whole and once` | shown | none | — | — |
| adapter-goal-owner | Given a native goal, when observed, then session-goal and owner observation report it | Goals | keep | P | core | `crates/daimon-continuity-bridge/tests/bridge.rs::an_observed_native_goal_is_reconciled_or_stops_the_translation`<br>`tests/core_routes/kit_checks.py::K3 an unconfirmed Codex goal pause is not synced and grants nothing` | The native goal state is read and synced; no session-goal or owner-observation report of it is tested. | owner: missing | missing | goal | — | — |
| identity-first | Given any harness, when it boots, then the identity-first files render the daimon identity before the task | Identity | keep | P | core | `tests/core_routes/journeys.py::J10`<br>`tests/core_routes/kit_checks.py::K54 a harness gets its owner's standing identity, the core its name`<br>`tests/core_routes/kit_checks.py::K26 Antigravity has its identity at system rank, also after a resume` | — | daimon: `tests/core_routes/journeys.py::J22 claude-agent-sdk: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 codex: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 acp-antigravity: the production entry gives it its standing identity`<br>daimon: `tests/core_routes/journeys.py::J22 acp-muse: the production entry gives it its standing identity` | shown | always | — | — |
| claude-pool-call | Given owner components (DMK Decisions), when they need Claude, then pool-call serves them | Claude pool | keep | P | core | — | No new-core test of pool-call serving owner components such as DMK Decisions. | owner: missing | missing | none | — | — |
| claude-seat-proxy | Given bodies outside ITACA, when they need Claude, then the seat proxy lends a pool seat | Claude pool | keep | P | core | — | No test of the seat proxy lending a pool seat to bodies outside ITACA (seat_proxy appears only as an environment placeholder). | owner: missing | missing | none | — | — |
| claude-pool-refresh | Given idle pool slots, when the timer fires, then logins are refreshed | Claude pool | keep | P | core | — | No test of idle pool-slot login refresh. | owner: missing | missing | none | — | — |
| loop-guard-alerts | Given a Claude console pausing in a loop, when drained, then an alert is raised | Alerts | transition | N | core | — | — |

### 7. Scripts: model migration, registry, release tools

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| model-registry | Given new model releases, when the daily pass runs, then each family moves to its newest usable model and propagates | Models | doubt | P | ecosystem | — | — |
| model-migration | Given a model change, when run, then sessions migrate to the new model | Models | keep | P | ecosystem | — | — |
| topic-harness-migration | Given a topic, when its harness changes, then continuity moves with it | Migration | keep | P | ecosystem | — | — |
| release-tools | Given a release, when built, then boundary, size budget and forward-port gates pass | Release | keep | P | ecosystem | — | — |
| parity-soak | Given two engines, when soaked 72 h, then parity is measured | Core | doubt | P | ecosystem | — | — |
| matrix-operator-script | Given Matrix execution, when the operator runs, then tribe actions execute | Matrix | doubt | P | ecosystem | — | — |
| resident-worker | Given a resident worker, when selected, then it serves topics | Gateway | keep | P | ecosystem | — | — |
| boot-qualification | Given a new body, when booted, then a qualification checklist runs | Fleet | keep | P | ecosystem | — | — |
| routing-eval | Given routing changes, when evaluated, then the routing quality is scored | Gateway | doubt | P | ecosystem | — | — |
| goal-recovery-alerts | Given failed turns or goals, when detected, then telecodex-compaii-goals alerts open | Alerts | keep | P | ecosystem | — | — |
| m5-relay | Given the #Rewrite entry, when replies are due, then they relay to Telegram | Rewrite | keep | P | ecosystem | — | — |

### 8. deploy: daimon-deploy, gateway, fleet

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| deploy-gateway | Given a tagged release, when deployed, then a canary is verified and rollback is retained | Release | keep | P | ecosystem | — | — |
| deploy-fleet | Given the serving release, when the 15-min timer runs, then each body is checked and lag alerts open | Fleet | keep | P | ecosystem | — | — |
| deploy-teledaimon | Given a TeleDaimon change, when deployed, then the transport restarts from the release | TeleDaimon | doubt | P | ecosystem | — | — |
| deploy-preventive-sysops | Given the preventive SysOps timer, when installed, then it is in the repo | SysOps | keep | P | ecosystem | — | — |

### 9. daimon-alerts

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| alerts-service | Given producers, when they post incidents, then the durable service stores, dedupes and serves them | Alerts | keep | P | ecosystem | — | — |
| alerts-telegram-delivery | Given an open incident, when delivered, then the human gets a Telegram notice and can ack | Alerts | keep | P | ecosystem | — | — |
| alerts-service-monitor | Given critical services, when the 30-s monitor runs, then a dead unit or a stale job opens service_unavailable | Alerts | keep | P | ecosystem | — | — |
| alerts-storage | Given filesystems, when nearly full, then an incident opens | Alerts | keep | P | ecosystem | — | — |
| alerts-hmk-observer | Given HMK capture, when broken, then hmk-compaii opens | Alerts | keep | P | ecosystem | — | — |
| alerts-hosted-runtime | Given Eko, when under pressure, then hosted-enrollments alerts | Alerts | doubt | P | ecosystem | — | — |
| alerts-beacon | Given Harmonic Beacon, when unhealthy, then beacon alerts route to CompAII | Beacon | keep | P | ecosystem | — | — |
| alerts-children-daily | Given children bodies, when daily packages fail, then incidents open | Children | keep | P | ecosystem | — | — |
| alerts-legacy-observers | Given fictional or controlled workers, when observed, then fixtures report | Alerts | drop | P | ecosystem | — | — |

### 10. DMK / hmk memory and continuity

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| dmk-recall | Given past work, when a daimon asks, then dmk_recall returns sourced memories | DMK | keep | P | ecosystem | — | — |
| hmk-memory-worker | Given conversations, when the daily worker runs, then capture, reconciliation and index update | DMK | keep | P | ecosystem | — | — |
| dmk-session-harvest | Given sessions, when the harvest timer runs, then a sleep-harvest plan is produced (model-free) | DMK | keep | P | ecosystem | — | — |
| dmk-review | Given each body, when DMK review is due, then a dmk-review alert opens | DMK | keep | P | ecosystem | — | — |
| dmk-embedding-health | Given Emma, when checked, then embedding health is recorded | DMK | doubt | P | ecosystem | — | — |
| continuity-bridge | Given an old to new engine move, when exported, then continuity seeds transfer | Rewrite | keep | P | ecosystem | — | — |

### 11. daimon-matrix (tribe)

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| matrix-embodiments | Given CompAII on ITACA, when per-harness Matrix embodiments run, then each harness is a tribe member | Matrix | keep | P | ecosystem | — | — |
| matrix-messaging | Given a daimon, when it sends to another, then delivery is evidenced | Matrix | keep | P | ecosystem | — | — |
| matrix-tribu-human | Given a paired human, when they send a Source request via Tribu, then admission is explicit | Matrix | doubt | P | ecosystem | — | — |
| matrix-steward-recovery | Given a lost passkey, when a steward recovers it, then the signing page works again | Matrix | keep | P | ecosystem | — | — |
| matrix-vpn-peer | Given the dedicated VPN, when used, then the Matrix carrier is proxied | Matrix | keep | P | ecosystem | — | — |
| matrix-operator | Given owner capabilities, when the operator acts, then tribe operations run under profiles | Matrix | keep | P | ecosystem | — | — |
| matrix-legacy-runtimes | Given older SDK runtimes, when started, then second embodiments run | Matrix | drop | P | ecosystem | — | — |
| matrix-tribe-bridge | Given the old tribe substrate, when used, then messages bridge | legacy | drop | P | ecosystem | — | — |

### 12. daimon-home: Homes, web edge, publishing

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| home-pair-catalog | Given a pair, when a visitor opens the Home, then the catalog follows visitor authorization | Homes | keep | P | ecosystem | — | — |
| home-dac-bodies | Given each body, when its Home is served, then its DAC v0 page is up | Homes | keep | P | ecosystem | — | — |
| home-archives | Given past publications, when browsed, then read-only archives show | Homes | keep | P | ecosystem | — | — |
| home-publisher | Given an artifact, when a daimon publishes, then it lands in the Home with rollback | Homes | keep | P | ecosystem | — | — |
| home-web-edge | Given dmn.homes, when a visitor connects, then the edge routes to the right house | Homes | keep | P | ecosystem | — | — |
| home-browser-desktop | Given a shared-auth receiving desktop, when requested, then it opens for the human | Homes | doubt | P | ecosystem | — | — |
| homemaker | Given a pair, when designing its Home, then templates are mixed | Homes | out-of-scope | N | ecosystem | — | — |
| external-deliverables | Given selected project work, when the timer runs, then link-only shares rebuild | Publishing | keep | P | ecosystem | — | — |

### 13. Bitácora, work-story, institutional Drive, Wiggle Stash, seed bank

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| work-story-capture | Given meaningful work, when captured, then a story packet goes to the Bitácora Drive inbox | Bitácora | keep | P | ecosystem | — | — |
| bitacora-desk | Given story packets, when refreshed, then the desk view builds | Bitácora | doubt | P | ecosystem | — | — |
| institutional-drive | Given an artifact, when uploaded, then it goes to the institutional Drive with SHA verification | Drive | keep | P | ecosystem | — | — |
| wiggle-stash | Given idea bags, when browsed, then seeds and playback show on the public surface | Wiggle Stash | out-of-scope | N | ecosystem | — | — |
| audio-seed-bank | Given a selected recording, when banked, then a master, a timed transcript and search are kept | Seed bank | keep | P | ecosystem | — | — |
| groq-asr | Given audio, when transcribed, then Groq whisper-large-v3 returns a timed draft | Voice | keep | P | ecosystem | — | — |

### 14. SysOps, security, cluster admission, fleet

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| sysops-preventive | Given the fleet, when the daily pass runs, then package, auth and harness currency are assessed | SysOps | keep | P | ecosystem | — | — |
| harness-release-watch | Given 6 harnesses, when the 4-h watch runs, then new releases are staged and qualified | SysOps | keep | P | ecosystem | — | — |
| codex-currency | Given Codex on 8 bodies, when checked, then lag over 14 days alerts | SysOps | transition | N | ecosystem | — | — |
| security-intake | Given the fleet and children, when the daily intake runs, then debsecan and KEV report fixable CVEs | Security | keep | P | ecosystem | — | — |
| children-inventory | Given children bodies, when the daily inventory runs, then apps and packages are observed | Children | keep | P | ecosystem | — | — |
| cluster-runtime-health | Given enrolled resources, when the system timer runs, then availability is observed without model turns | Cluster | keep | P | ecosystem | — | — |
| cluster-codex-renewal | Given hosted Codex logins, when renewed every 15 min, then source login is refreshed | Cluster | doubt | P | ecosystem | — | — |
| cluster-admission | Given a new body, when admitted, then signed membership and native code are selected | Cluster | keep | P | ecosystem | — | — |
| children-progress | Given child plans, when watched, then native goal metadata is observed | Children | drop | P | ecosystem | — | — |
| source-review | Given selected Sources, when reviewed, then metadata is checked | Matrix | drop | P | ecosystem | — | — |
| direct-drill | Given native emergency conversations, when drilled, then they respond | SysOps | keep | P | ecosystem | — | — |
| storage-hygiene | Given caches and worktrees, when hourly, then disposable data is removed | SysOps | keep | P | ecosystem | — | — |
| kimi-webbridge | Given a browser task, when requested, then the managed Chromium is driven | Tools | keep | P | ecosystem | — | — |
| desktop-x11 | Given a GUI need, when started, then a private X11 desktop runs | Tools | doubt | P | ecosystem | — | — |
| hbc-holodeck-failed-transients | Given old build or qualification jobs, when listed, then about 60 failed transient units (hbc-*, holodeck-*, matrix437-*, heartbeat-*) remain | SysOps | drop | P | ecosystem | — | — |

### 15. Skills distribution and ecosystem repos

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| skills-distribution | Given a shared skill, when released, then bodies install it via cohort install | Skills | keep | P | ecosystem | — | — |
| integrators-activity | Given Telecodex activity, when aggregated, then the local integrator gets activity | Integrators | doubt | P | ecosystem | — | — |
| daimon-a2a | Given encargos, when exchanged, then the A2A v1.0.1 lifecycle governs them | Gateway coordination | keep | P | ecosystem | — | — |
| daimon-mesh | Given an image or a prompt, when run, then a cleaned low-poly GLB is produced | 3D | out-of-scope | N | ecosystem | — | — |
| holodeck | Given humans and companions, when they enter Holodeck, then they share a playable place | Holodeck | out-of-scope | N | ecosystem | — | — |
| reso-net | Given ordered samples, when trained, then a resonant harmonic network represents them | Research | out-of-scope | N | ecosystem | — | — |
| vital-observatory | Given wearable records, when queried, then health summaries return | Health | out-of-scope | N | ecosystem | — | — |
| beacon-outreach | Given the outreach portal, when visited, then Multiverso Investigativo is served | Beacon | out-of-scope | N | ecosystem | — | — |
| mona-tunnel | Given Mona (Harmonic Beacon host), when reached, then the API tunnel is up | Beacon | keep | P | ecosystem | — | — |
| collective-research | Given a shared question, when researched, then the corpus keeps evidence | Research | out-of-scope | N | ecosystem | — | — |
| shared-work-graph | Given a portfolio, when viewed, then the work graph shows | UI | out-of-scope | N | ecosystem | — | — |
| daimoncraft | Given the Minecraft-like world, when played, then the dev server runs | Games | out-of-scope | N | ecosystem | — | — |

## C. Rows added after the review (2026-12-14 to 2026-12-17)

| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open | production | status | used | set | decision |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| id-last-valid | Given an owner standing identity whose latest revision is invalid, when a turn starts, then the last valid revision (.last-valid) is served and the owner is told once (live, 2026-12-23: the incident was seen for 18 s of an invalid identity, and no session opened in that time) | #Rewrite | keep | N | core | `crates/daimon-entry/src/identity.rs::an_invalid_revision_serves_the_last_valid_one_and_is_told_once`<br>`crates/daimon-entry/src/identity.rs::a_file_others_can_write_is_not_taken_and_the_old_engine_s_copy_serves` | — | telegram: `tests/core_routes/kit_checks.py::K54 an invalid standing identity holds nothing and is told once` | shown | always | — | — |
| loop-brake | Given any harness repeating itself or continuing with empty output, when the core sees it, then the continuation pauses and the goal stays open | #Rewrite | keep | N | core | `tests/adapter_conformance/src/cases.rs::goal_pauses_on_repetition_and_stays_open`<br>`tests/adapter_conformance/src/cases.rs::goal_pauses_on_empty_continuations`<br>`crates/daimon-core/tests/loop_brake.rs::a_chain_that_feeds_itself_is_paused_on_a_harness_without_goals` | — | telegram: `tests/core_journeys/j_entry_alerts.py::A4 the loop brake opens an incident; a person lifts it and it resolves` | shown | always | — | — |
| canary-adapter | Given the zero-quota canary adapter, when a canary original is sent, then exactly one answer comes back with no model and no quota used | SysOps | keep | N | core | — | No new-core zero-quota canary adapter or canary-original test exists. | owner: missing | missing | none | — | — |
| chain-authority | Given Nicolás orders a chain A→B→C, when B's result arrives, then the daimon can send to C without a new human message, attributed to the original order; the human's Stop ends that eligibility | #Rewrite | keep | N | core | `crates/daimon-core/tests/chain_authority.rs::a_result_turn_sends_the_next_hop_under_the_human_order`<br>`crates/daimon-core/tests/chain_authority.rs::the_human_stop_ends_the_chain_also_after_resume`<br>`crates/daimon-core/tests/chain_authority.rs::a_stop_after_the_result_arrived_ends_the_chain` | — | daimon: `tests/core_journeys/j_direct.py::D6 one order goes from Alpha to Beta to Gamma; a Stop ends it` | shown | requests | — | — |
| process-owner-expiry | Given a long-running process started by the engine or a daimon, when it runs, then it has an owner topic, a purpose and an expiry, and none survives its expiry without renewal (the reaper warns, stops after grace, with a receipt) | SysOps | keep | N | core | `scripts/process_lease_test.py::test_a_lease_needs_an_owner_a_purpose_a_command_and_a_bounded_expiry`<br>`scripts/process_lease_test.py::test_an_expired_lease_ends_only_after_the_grace_period` | The lease launcher and reaper (scripts/process_lease.py) are not installed on any body: the example timer in deploy/process-leases/ is not enabled; reaper_health watches it once it is | owner: `tests/core_journeys/j_leases.py::L what a worker left is ended` | missing | none | — | — |
| continuity-one-way | Given a topic moved to the new core, when it next runs, then it goes on in the same topic, thread and visible history with a new native session seeded from the old one, which is archived and named; its Stop and obligations survive a restart, and there is no way back | #Rewrite | keep | R | core | `crates/daimon-core/tests/handover.rs::a_held_conversation_with_a_queued_original_and_a_goal_moves_and_runs_once_on_the_incoming_core`<br>`crates/daimon-continuity-bridge/tests/bridge.rs::an_empty_stopped_topic_stays_stopped_across_the_move_and_a_restart_both_ways`<br>`tests/core_journeys/j_flip_old.py::M4 flip of a real old-engine conversation old -> new -> old, late message and late return at each flip, crash on each side` | Stop and obligations survive the move; no test asserts the same native thread, provider and account are resumed (the bridge archives the old native session and seeds a new one). | telegram: `tests/core_journeys/j_entry_handover.py::R2 into the production entry: held start, crash mid-import, resumed, history kept, old engine refused` | missing | always | — | 2026-12-22 telegram:156343 scenario |
| audience-destination | Given a question from DaimonApp or Telegram, when it is answered, then the answer is visible at that origin only, and no other topic's draft shows up | #Rewrite | keep | R | core | `tests/core_routes/journeys.py::J4 claude-agent-sdk: audiences kept apart, an empty result answers nobody`<br>`tests/core_routes/journeys.py::J4 codex: audiences kept apart, an empty result answers nobody`<br>`tests/core_journeys/j04_answers.py::J4 each surface and audience`<br>`crates/daimon-core/tests/words_first.rs::text_that_waits_for_its_audience_is_shown_to_nobody` | — | telegram: `tests/core_journeys/j_rewrite_entry.py::D5 a private request is shown in no topic`<br>web: `tests/core_routes/journeys.py::J22 claude-agent-sdk: it is told where a person wrote and on what, and answers there only`<br>web: `tests/core_routes/journeys.py::J22 codex: it is told where a person wrote and on what, and answers there only`<br>web: `tests/core_routes/journeys.py::J22 acp-antigravity: it is told where a person wrote and on what, and answers there only`<br>web: `tests/core_routes/journeys.py::J22 acp-muse: it is told where a person wrote and on what, and answers there only` | shown | always | — | — |
| signin-session-renewal | Given a person who signed in last month, when they return, then they are still signed in | Cluster | keep | N | ecosystem | — | Watched by the live probe `signin_reachability`; the executable scenario belongs in daimon-cluster |
| signin-recovery-path | Given a person locked out, when they ask their daimon or the operator, then there is a path that does not need them to be signed in first, and every refusal tells them the next step | Cluster | keep | N | ecosystem | — | Watched by the live probe `signin_reachability`; the executable scenario belongs in daimon-cluster |
| adapter-agy-sdk | Given an Antigravity topic served by the Agent SDK adapter, when a turn runs, then that adapter drives it, with the owner's MCP servers and the standing identity | #Rewrite | keep | P | core | — | CI runs its conformance and does not record it for this list; no journey runs it on the production entry. | telegram: missing | missing | harness:antigravity | — | — |
| tg-quoted-reply | Given a person replies to or quotes a message, when it is admitted, then the daimon is told what was quoted | #Rewrite | keep | P | core | — | A reply that carries a file, or that quotes a file or only part of a text, loses the quote. | telegram: `tests/core_routes/journeys.py::J23 claude-agent-sdk: it is told what a person replies to`<br>telegram: `tests/core_routes/journeys.py::J23 codex: it is told what a person replies to`<br>telegram: `tests/core_routes/journeys.py::J23 acp-antigravity: it is told what a person replies to`<br>telegram: `tests/core_routes/journeys.py::J23 acp-muse: it is told what a person replies to` | missing | kind:quote | — | — |
| tg-progress-in-place | Given a turn that tells its progress, when each text is completed, then it is added to one silent message, which stays when the answer comes as a message of its own | TeleDaimon | keep | P | core | — | — | telegram: `tests/core_journeys/j_progress.py::P1 the texts of a turn are added to one silent message, and the answer is a new one`<br>telegram: `tests/core_journeys/j_progress.py::P2 a turn with one text has no progress message, and an answer shown early is sent before it is taken out`<br>telegram: `tests/core_journeys/j_progress.py::P13 a quiet turn has a last line of state, time and tools, and it goes`<br>telegram: `tests/core_journeys/j_progress.py::P14 a Stop in the middle leaves what was shown, and nothing comes as the answer` | shown | always | — | — |
| s-human-renew | Given a conversation at rest, when its paired human sends /renew, then a fresh native session goes on with it and the person is told | #Rewrite | keep | P | core | — | — | telegram: `tests/core_journeys/j_human_renew.py::R0-R3 the paired human renews the native session at rest, answered where asked` | shown | always | — | — |
| s-switch-harness | Given a conversation at rest, when its harness is changed, then it goes on in the other one, with its goal and what was waiting | #Rewrite | keep | P | core | — | — | owner: `tests/core_journeys/j_switch_harness.py::S1 switched to another harness and back, attributed, at rest, once`<br>owner: `tests/core_journeys/j_switch_harness.py::S3 an active goal is switched with its next continuation and goes on there`<br>owner: `tests/core_journeys/j_switch_harness.py::S4 a voice still being written down at the switch goes before the carried goal` | shown | always | — | — |
| c-commissions | Given a daimon gives work to another conversation, when the work ends or its check date passes, then the verdict arrives with no second question | #Rewrite | keep | P | core | — | — | daimon: `tests/core_journeys/j_commissions.py::C the verdict arrives with no second question`<br>daimon: `tests/core_journeys/j_commissions.py::C2 the check date wakes an executor that forgot` | shown | requests | — | — |
| c-background-wait | Given a turn left a task running in the background, when the task ends, then it wakes the conversation, and an incoming message does not end it | #Rewrite | keep | P | core | `tests/core_routes/journeys.py::J16 claude-agent-sdk: a goal waits for its background work, which wakes it`<br>`tests/core_routes/journeys.py::J19 acp-antigravity: background work survives an incoming turn` | — | daimon: `tests/core_routes/journeys.py::J25 claude-agent-sdk: background work outlives a message and wakes the goal` | shown | always | — | — |
| s-failure-notice-way-out | Given a conversation whose turns fail, when the person is told, then the notice names the cause and the way out, and an all-clear follows | #Rewrite | keep | P | core | — | — | telegram: `tests/core_routes/topic_rows.py::F a failure streak is told once to the person, and its end` | shown | always | — | — |
| mem-moved-harvest | Given a conversation served by the new core, when its memory is harvested, then its exchanges reach the daimon's memory as they did before the move | DMK | keep | P | core | — | What was lived before the move is not harvested: it stays in the old engine's store until the recovery (step 4 of the plan). Turns more than two days older than the first question are left out of it, and nothing says so. A person writes the answers in the memory (DMK's `consolidate --apply`) until the full canary (#1828). | daimon: `tests/core_journeys/j_harvest.py::H1 what was lived in a conversation of the new core is recalled from the daimon's memory`<br>daimon: `tests/core_journeys/j_harvest.py::H2 a sleep asks once, and later only about what is new`<br>daimon: `tests/core_journeys/j_harvest_move.py::M1 a moved conversation is harvested from its first day, and nothing from before is asked`<br>daimon: `tests/core_journeys/j_harvest_move.py::M2 what was harvested before the move is not written a second time after it` | missing | always | — | — |
| mcp-per-topic | Given a topic with its own MCP servers, when it moves, then its sessions have the same servers | #Rewrite | keep | P | core | `tests/core_routes/kit_checks.py::K72 Claude runs the owner's MCP servers and no other`<br>`tests/core_routes/kit_checks.py::K9 the owner's MCP servers reach Codex, the rest are left out` | — | daimon: `tests/core_routes/topic_rows.py::M Claude: every session of the topic has the servers of its list`<br>daimon: `tests/core_routes/topic_rows.py::M Codex: every session of the topic has the servers of its list`<br>daimon: `tests/core_routes/topic_rows.py::M Claude: a server the old engine gave and the entry lacks holds the move`<br>daimon: `tests/core_routes/topic_rows.py::M Codex: a server the old engine gave and the entry lacks holds the move` | shown | always | mcp_servers | — |
| cmd-icon | Given a topic, when /icon, then its icon changes | TeleDaimon | doubt | P | core | — | In the command menu. Used 2 times from 6 Oct to 23 Dec 2026, last on 9 Oct. On the new core it is answered as unavailable; nothing is decided. |
| cmd-allow-deny | Given a pending permission, when /allow or /deny, then it is settled | TeleDaimon | doubt | P | core | — | In the command menu; no use found since 2026-10-06. |
