# Rolling Gateway updates

Tracking issue: [#1199](https://github.com/AlterMundi/DaimonApp/issues/1199).

Production deployment must preserve active turns. A change that cannot yet
use the qualified rolling procedure remains staged.

## Resident JSONL transport

The resident worker starts one pinned native adapter from a private local
service. It uses the existing adapter JSONL messages. The collector can
disconnect without ending the native process or dropping its output.

- The Unix socket admits one collector with the same receiving UID. The
  executable and its arguments are fixed at service startup.
- An exact input sequence and its bytes are committed before the first pipe
  write. After a lost acknowledgement, reading the same sequence returns its
  receipt without writing again. A write with an uncertain outcome remains
  uncertain. An attaching collector can inspect the version, exact attempt and
  retained input status without submitting a frame. The input receipt view
  follows the existing input sequence and exposes protocol decisions and
  correlation IDs without repeating prompt, correction or tool-result text.
  A broker restart must never use the same attempt to start a child.
- Adapter output is stored before it becomes visible. A succeeding collector
  reads from its committed cursor and observes the terminal state after the
  final output frame. An explicit release after canonical settlement retires
  the service and keeps its journal for audit. If the collector exits before
  settlement, the successor can still claim the broker socket.
- The service owns its private state directory, bounded journal and native
  process group. This transport does not grant model or peer authority. The
  Gateway must still authenticate the original writer, record the native
  submission decision, and validate steering and controller calls.
- The prototype fixture restarts a collector in a different systemd cgroup
  after a native admission and an unacknowledged correction. It observes the
  same native worker PID and a single final result. It uses a synthetic worker.

Run the disposable user-systemd qualification:

```sh
RESIDENT_WORKER_TEST_SYSTEMD=1 python3 -B tests/resident_worker_io.py
```

## Gateway integration and release qualification

1. Bind the resident attempt to Gateway's existing persisted owner, topic,
   native session, original and generation. Journal the protocol continuation
   at each admission, steer and controller boundary so another Gateway can
   rebuild the same collector. Commit applied effects with their output cursor.
   Expose unresolved native sends rather than resubmitting them. Keep the
   independent Codex App Server on its existing same-turn attachment route.
2. Keep the owner's listener and TeleDaimon's projection socket available
   across the binary swap, with existing credentials, offsets and receipt
   ownership. Remove lifecycle coupling that would restart Activity or
   TeleDaimon with Gateway. Verify the alerts producer cursor and deduplication
   on the same operation.
3. Qualify the exact successor and rollback build together on a disposable
   stack with one running synthetic-provider turn per supported harness
   (Claude, Codex, Antigravity, Muse, Qwen and MiniMax). Restart the real
   Gateway and require the same native turn identifiers, one submission per
   original, correct steering, one final result per turn, and healthy
   TeleDaimon, Activity and Alerts. Exercise both successful selection and
   rollback, including a lost acknowledgement and an incompatible successor.
4. Use the qualified selector for production. Prepare the compatibility
   manifest and capture live turn identities; change the release selector,
   restart only Gateway, reattach each live attempt, and verify the result
   paths. If verification fails, select the compatible predecessor using the
   same procedure. Retain one operation receipt with the qualified pair,
   affected turns, connections that remained available, and any unconfirmed
   native or projection outcomes.

The routed foreground executor can launch the existing adapter in a transient user
service outside Gateway's cgroup and collect its JSONL over the resident socket.
This route is for isolated qualification. Configure a private mode-0700 state
root, an absolute `systemd-run` executable and the fixed broker command under
the foreground profile's `resident_worker` section. Keep the test root and its
journals until the exact outcome is inspected, then remove the disposable root.
The service has an independent lifetime bound. Collector shutdown detaches.
An explicit failure while collecting can abort only its own attempt.

The canonical turn records the exact resident attempt and output cursor alongside
its submission, native acceptance and terminal settlement. On startup an opted-in
receiver reserves the session worker for recovery of the original resident attempt.
It checks the retained owner, native body, topic generation, broker binding and
written submission decision before reading from the committed cursor. It starts no
new upstream process. The collector journals controller calls before dispatch
and saves the bounded reply before writing it to the worker. A successor skips
replies already received, sends a saved reply when its wire input is confirmed
absent, and reports an unconfirmed effect without invoking the call again. It
also restores already-written corrections and reconciles their acknowledgement
and final coverage. After native steering readiness, the successor accepts new
corrections on the same worker when the retained workspace still matches.
Unsupported terminal receipts retain the single-writer boundary.

The disposable Claude creation fixture can restart the actual Gateway while the
synthetic native adapter remains in flight. Enable
`RESIDENT_WORKER_TEST_SYSTEMD=1 RESIDENT_WORKER_TEST_RESTART=1` for that case.
The fixture verifies the same worker process, one native attempt, one canonical
result and one Telegram reply. It checks a controller reply on either side of
the restart. Set `RESIDENT_WORKER_TEST_REPLAY_REPLY=1` to hold the first reply
between canonical storage and native delivery. Set
`RESIDENT_WORKER_TEST_STEER=1` to submit a correction before the restart and
receive its native acknowledgement and final coverage afterwards. Add
`RESIDENT_WORKER_TEST_STEER_ACK_BEFORE=1` to verify recovery of an already-applied
acknowledgement. Add `RESIDENT_WORKER_TEST_STEER_AFTER=1` to send a second
correction to the successor and observe a fresh Telegram draft before final
settlement. The socket-loss case verifies the broker stays reachable until the
canonical transaction is complete. Set `RESIDENT_WORKER_TEST_ARTIFACT=1` to
verify a file written after restart is retained once against the original turn
with its exact content hash. Add `RESIDENT_WORKER_TEST_REPLACE_ARTIFACT_DIR=1`
to verify a replacement directory is excluded while the original turn still
delivers its answer.

Set `RESIDENT_WORKER_TEST_TERMINAL=uncertain` to retain a worker-reported
unknown effect, `subscription_limited` to retain the reset and show one quota
notice, or `interrupted` to settle a native cancellation on the retained turn.
The interrupt fixture confirms the wire write before the restart by default.
Add `RESIDENT_WORKER_TEST_INTERRUPT_AFTER=1` to send it from Telegram after the
successor has reattached. Both interrupt cases verify one command in the
journal. Set `RESIDENT_WORKER_TEST_TERMINAL=exited` to verify a confirmed
independent worker exit without a native outcome. Gateway releases the running
slot and retains the input as uncertain without resubmitting it. Losing only
the collector connection remains a separate recoverable condition.

The same systemd restart fixture covers the routed protocol for Antigravity,
Qwen and MiniMax. Each synthetic adapter stays in the same cgroup and native
session while the Gateway process is replaced. The fixture checks one start,
one committed submission, the terminal output cursor and one published final.
The receiving qualification below also tests the installed native clients with
loopback providers. It remains separate from the production selection receipt.

For installed Antigravity, Qwen Code, MiniMax Code and Muse, run
`python3 -B tests/resident_portable_native_io.py PATH_TO_GATEWAY HARNESS PATH_TO_CLI`.
Select the deployed Node version with `RESIDENT_ACP_TEST_NODE` when the CLI
requires it. The loopback provider holds the root request open during an actual
Gateway restart, and the test verifies the same CLI PID, cgroup, Gateway turn
and native session plus one root submission and one canonical answer. It
records native title and goal reminder requests separately. The Muse fixture
also retains its exact MSP command ID, using a synthetic endpoint following
the [Muse SDK quickstart](https://meta-models.github.io/muse-code-sdk/1.4/generated/examples/quickstart-journey/).
Antigravity uses its [documented custom Gemini endpoint](https://antigravity.google/docs/install?tab=cli).
These fixtures use synthetic credentials and do not test production allowance
or authenticate against provider accounts. Set `FOREGROUND_TEST_RESIDENT_ROLLBACK`
to a second binary to test both directions while holding the same native turn.
The installed Codex fixture accepts the same variable.

Run `python3 -B tests/resident_codex_io.py PATH_TO_GATEWAY PATH_TO_CODEX`
for the separately supervised Codex App Server. The loopback Responses
provider holds a real native turn while Gateway restarts. Gateway checks
retained native output at startup and attaches to the exact physical writer.
The startup pass selects collections with a recorded physical turn. Nexus
continues to reconcile its accepted requests through its exact-turn summary
reader. The fixture requires automatic attachment before the periodic recovery pass,
one provider request, one displayed final and settlement of the original
Telegram receipt. The independent Activity observer keeps its PID and publishes
a fresh connected reading after replacement. A legacy rollback has until its
first periodic pass to attach. The owner `attach-active` command remains
available for explicitly scoped recovery.

## Continue a turn that a replacement cut

Busy is not a reason to hold a rollout. When a replacement does cut a portable
turn, Gateway continues it once, without resending the original.

A turn counts as cut when its original was submitted to an established native
session and the collecting writer was replaced before a native outcome: the
successor finds the predecessor's submission at startup (a worker that did not
survive with a resident binding), or it finds the resident worker exited
without a terminal frame. The original stays `uncertain` and keeps its receipts.
The `rollout_cut` receipt on the original records the time and cause.

The shared recovery loop then admits exactly one attributed continuation
(channel `local-rollout-continuation`, author kind `rollout_continuation`)
into the same topic, once the topic is idle. It resumes the same native
session, which already holds the original and the work done before the cut.
Its text says that it comes from Gateway recovery, not from the paired human,
that the original is not being resent, and that effects in flight at the cut
are uncertain and must be checked before anything is repeated. If the session
does not hold the original, it says so instead of guessing. The claim is
recorded on the original (`rollout_cut.claim`), so a lost dispatch
acknowledgement never creates a second continuation. A newer paired human
original in the same topic supersedes it (`claim = superseded`); Stop fences and
maintenance holds defer it. For Claude, the existing terminated-writer proof
releases a resume fence first. Codex keeps its own route: the App Server
retains the physical turn and the successor reattaches to it.

While a rollout fence is armed, the original-delivery loop leaves originals the
fence deferred to the rollout requeue, so the fence keeps new work out of the
replacement window.

Qualify with `python3 -B tests/rollout_cut_io.py PATH_TO_GATEWAY HARNESS PATH_TO_CLI`
for Qwen, MiniMax, Muse and Antigravity. It kills the resident worker while
Gateway is stopped, then requires one continuation on the same native session,
one published answer, no canonical result on the cut turn and an uncertain
original. The Claude resident fixture covers the same path with
`RESIDENT_WORKER_TEST_SYSTEMD=1 RESIDENT_WORKER_TEST_RESTART=1 RESIDENT_WORKER_TEST_TERMINAL=exited python3 -B tests/creation_io.py PATH_TO_GATEWAY`.

## Keep owner ingress present during selection

The owner service can inherit one systemd descriptor named `daimon-owner`.
Use the configured owner socket path in `ListenStream`, an owner-only parent
directory, `SocketMode=0600` and `FileDescriptorName=daimon-owner`. Keep that
socket unit active while restarting only the service. The service retains the
existing peer and command checks. TeleDaimon continues to hold its own
projection socket and offset. A request queued in the listener can be accepted
by the successor. An in-progress call whose reply was lost still requires
receipt-based recovery.

Both selected binaries must support this listener before qualifying an
in-place rollback. A predecessor that binds its own path needs the earlier
listener arrangement. Keep Activity outside the Gateway service lifecycle
and verify its PID and output during qualification.

Run `python3 -B tests/resident_owner_socket_io.py PATH_TO_GATEWAY` with a user
systemd manager. The disposable services prove the owner socket inode survives
a real restart, an owner request queues while Gateway is absent, and the same
TeleDaimon process and projection socket handle a Telegram update that arrived
during the replacement. Set `RESIDENT_ALERTS_TEST_BINARY` to the installed
Daimon Alerts executable and `RESIDENT_ALERTS_TEST_SOURCE` to its source checkout
to include a disposable real Alerts instance. The owner socket fixture reads
the same retained incident and delivery through that healthy instance after
the Gateway process changes.

## Warm-session latency

Reattaching to an already active attempt and reusing an idle native session
across distinct turns are separate operations. Implement and qualify
reattachment first. Then reuse an idle session only when owner, workspace,
profile, credential lane and requested native identity still match. Retire
stale workers on idle or when their first new turn cannot be proven unsent.
Evict idle workers before approaching the owning service's memory or task
limits. Keep protocol deadlines for handshakes and acknowledgements separate
from deliberate native thinking time. Tune idle expiry and memory limits from
observed warm working sets. Do not include provider keys or prompt text in
timing events.

Record these timestamps for each original and native attempt:

| Event | Source |
| --- | --- |
| Original received | Gateway admission, before waiting for a worker |
| Worker started or reused | Resident service, with process generation and cold/warm classification |
| Workspace, configuration and MCP ready | Adapter readback for each stage it can separately attest |
| Selected account verified | Existing adapter credential or account confirmation; use unknown for opaque startup |
| Prompt submitted | Adapter at the existing native write boundary |
| First assistant text delta | Native stream, excluding tools, status and heartbeat; use unknown when the stream cannot expose it |
| First text projected and completed | Gateway or TeleDaimon receipt, and native terminal outcome |

Use monotonic durations within each process and an attributed operation ID
across the boundary. Record preparation spans separately when MCP and account
checks run concurrently. Compare paired cold and warm runs of the same
bounded task, version, model and credential lane. Report counts, median and
p95 per boundary; surface missing events and never infer model latency from
the final answer.

| Harness | Resident path and specific qualification |
| --- | --- |
| Codex | Reuse the shared App Server. Observe root deltas, steer or interrupt the exact physical turn, and reconnect without a second start. |
| Claude SDK | Retain the query and streaming input where the installed SDK supports successive turns. Keep MCP sessions and task updates alive. Verify original attribution and the accounting of child calls. |
| Claude Code Mode | Own the PTY from the resident service. Persist correlated output and capture acknowledged interactive input. Reconnecting a viewer must not send keystrokes automatically. Use assistant output as the observable boundary unless structured token events are available. |
| Antigravity | Keep the ACP session and MCP catalog attached. Verify prompt, permission handling, in-turn cancellation and any available native steering separately. |
| Muse | Keep the native MSP host with its subscription lane and durable session. Subscribe or reconcile by session, turn and command IDs. Verify streamed output, steer and cancellation on the installed MSP version. |
| Qwen | Keep the ACP session and the existing signed catalog. Verify the native correction readback on the same prompt; recognize closed prompts and preserve the exact retained session for the next turn. |
| MiniMax | Keep its ACP session and profile. Exercise the existing steer extension and exact cancellation against the live turn, and verify late results from the retained native session. |

The opt-in synthetic worker fixture can print local process/socket timings
with `RESIDENT_WORKER_TEST_TIMINGS=1`. Those timings describe the transport
and collector restart only. They include no provider, MCP discovery or
subscription handshake.

## First receiving lane: Claude SDK

Use Claude SDK first. Keep the existing native streaming input and the
paired-human steering authority on the original turn. The adapter offers
`progressStream` only when an authorized start explicitly opts in. The
acknowledged submission decision must select it before the adapter emits any
`native_progress` frames. Progress carries bounded root draft text, tool names
and correlated child start/terminal status. It does not carry tool arguments,
child transcripts or paths. The Gateway collector coalesces text into a
bounded transient draft for paired direct Claude turns in private Telegram
topics when `use_message_drafts=true`. It checks the existing turn audience
before publication. Internal returns and non-Telegram originals cannot select
this route. The canonical final answer uses the existing topic publication.
A draft failure leaves native execution and steering intact. Tool and subagent
status projection and durable recovery of live text still need qualification.

The disposable Gateway creation fixture keeps the synthetic native worker
open until the Telegram fixture observes the draft while the turn is running.
It then releases the worker and verifies its canonical final. The signed
foreground fixture also covers the installed Claude CLI and SDK with a loopback
provider and an independent TeleDaimon process. Set
`FOREGROUND_TEST_TELEGRAM_TOPIC=1 FOREGROUND_TEST_TELEGRAM_DRAFT=1` for that
fixture. The provider withholds the final SSE event until the Telegram endpoint
observes the draft on the selected running turn.

Set `FOREGROUND_TEST_TELEGRAM_TOPIC=1 FOREGROUND_TEST_TELEGRAM_RESIDENT=1`
in the signed foreground fixture with the installed Claude CLI and SDK.
The loopback provider holds its final SSE event after publishing the draft.
The fixture restarts Gateway, checks the same resident service PID, native
session and TeleDaimon projection socket, then verifies one canonical result
and one Telegram final without another provider request. Readiness,
re-identification and projection readiness can be retried during owner socket
replacement or while the owner sheds a connection, so a Gateway roll keeps the
same TeleDaimon process. TeleDaimon never sends an admission again in-process:
when the owner cannot complete one, it resumes polling from the Gateway's
retained offset, exactly as a restarted TeleDaimon would. Telegram admissions
retain their existing offset and receipt checks.

After replacement, verify that the current writer adopted each running
instruction. A surviving service PID only establishes worker continuity.
For an already committed attempt, the collector checks the receiving topic,
owner, generation, stop state and journal position. New tool operations still
check the current source authority. The canonical result retains its original
audience and delivery checks.

Set `FOREGROUND_TEST_RESIDENT_ROLLBACK` to a second compatible binary to
run a live predecessor → successor → predecessor sequence before releasing the
final event. The fixture checks that the same Claude turn and projection
socket survive both process replacements.

Use the existing joined Claude Telegram steer fixture as the native reference.
It delays a bounded shell tool, submits both a Telegram original and a
Conversation original while Claude is working, and verifies their receipts on
the original native turn, one Claude turn, and one canonical result. Use the
resident transport fixture to check collector replacement and duplicate input.
The joined receiving test must then exercise both properties in one run,
including a Gateway restart after native admission while the tool is held,
a live Telegram draft and subsequent progress. Observe unchanged native
worker identity, one final result, no repeated original, and working
TeleDaimon, Activity and Alerts.

After the authorized rollout, an owner can verify steer in the paired Claude
topic by starting a harmless turn with one tool long enough for a correction,
sending a different final-answer marker while that tool is running, and
checking that the correction changes the answer in the same turn. Inspect
both original and correction receipts and ensure the native turn ID is shared.
A visibly queued correction that only takes effect on the next turn fails
this check. Use the rolling-update qualification above when verifying a
production change for continuity.
