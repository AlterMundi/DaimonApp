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
  uncertain. A broker restart must never use the same attempt to start a child.
- Adapter output is stored before it becomes visible. A succeeding collector
  reads from its committed cursor and observes the terminal state after the
  final output frame. An explicit release after terminal drainage retires the
  service and keeps its journal for canonical reconciliation.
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

The resident transport is a qualification component. Gateway must consume it
and pass the full release exercise before this procedure is used in production.
