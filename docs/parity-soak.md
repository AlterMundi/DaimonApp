# Parity soak: an isolated Gateway under synthetic load and faults

`scripts/parity_soak.py` measures whether the Gateway keeps every original and
how much latency it adds over the native harness, and holds that measure under
faults. It is the tooling for the stability plan's P2 item ("measure parity and
sustain it"). Standard library only.

```sh
python3 -B scripts/parity_soak.py target/release/telecodex --smoke --report soak.json   # CI, about 2-3 minutes
python3 -B scripts/parity_soak.py target/release/telecodex --hours 0.5 --report soak.json
python3 -B scripts/parity_soak.py target/release/telecodex --hours 72 --fault-every 2400 --report soak.json   # see "A 72 hour run"
```

## Isolation

The soak never talks to a production Gateway, production Telegram or a model.
It reuses the IO journey machinery in `tests/` (`questions_io.Journey` and
`conversation_routing_io.CanonicalRouting`):

- the given binary is copied into a private temporary state directory and
  started with its own profile, journal, owner socket and `HOME`;
- Telegram is the journeys' fake Bot API on a loopback port;
- Codex is the journeys' fake app-server (WebSocket on loopback);
- portable harnesses run a fixture worker that speaks the Gateway's portable
  worker protocol and never calls a model. Like a real native session, a
  Claude fixture session remembers the original it committed: a Gateway
  recovery prompt that resumes that session (for example the rollout
  continuation after a restart) is answered for that original and recorded as
  a continuation, not as a second commit;
- the body-status transport is a local fixture script.

Every model, account, token and message is synthetic. The state directory is
removed at the end unless `--keep` is given. Its parent must be short enough
for a Unix socket path (the default temporary directory is).

## Harnesses and modes

| Route | Topic | Gateway path | Fixture behaviour |
|---|---|---|---|
| `claude-sdk` | 7 | `claude_foreground`, direct topic, drafts on | streams three draft deltas, then the final |
| `claude-console` | 9 | `claude_foreground`, direct topic, drafts on | one screen snapshot, a settle delay (1 s), then the final |
| `acp-qwen` | 8 | `qwen_foreground`, direct topic | ACP-style session and workspace attestation, final only |
| `codex` | 10 | Codex app-server topic | one commentary item, then the final answer |

Claude console and Claude SDK share one Gateway protocol (`claude_foreground`);
the fixture models only their streaming shape. Tmux, screen capture, hooks and
transcripts of a real console are not exercised.

## Measures

For every original the soak records, on the host's monotonic clock:

- **ingress → native admission**: the fake Bot API hands the update to the
  Gateway → the worker (or app-server) records the committed native write;
- **native first text → first visible text**: the worker emits its first text
  (draft, commentary or final) → the first Bot API message or draft carrying it;
- **native terminal → complete reply visible**: the worker emits its outcome →
  the Bot API message that carries the whole final reply.

Ordinary traffic sends one original per route every `--interval` seconds
(default 20, human-paced), at most one in flight per topic. All topics share
one fixture chat, which is private: the Gateway paces its Telegram writes at
1 s per chat there (3.5 s in a forum group), and drafts are debounced by the
same interval. A low `--interval` therefore measures saturation of that pacing
rather than the Gateway's own overhead.

Results are p50/p95/p99 per route, split into **cold** (the first original of
a route after each Gateway start) and **warm**. Originals affected by a fault are
reported with their fault and kept out of these distributions.

The **direct native** baseline drives the same fixture without a Gateway: the
same worker over its own pipe (spawn, prepare, decision, frames) or the same
fake app-server through a direct WebSocket client. The first direct run is cold,
the others warm. `added_first_text_p95_ms` is Gateway p95 minus direct p95 for
"first text"; the report flags it `within` or `exceeded` against
`--budget-ms` (default 250 ms, local transport). Network latency of each real
surface is not part of this measure.

## Faults

Faults are injected one at a time while ordinary traffic is paused, each on a
fresh topic of its own (a fault never colours another fault or the steady
routes). After each fault one ordinary original goes to the same topic
(`topic_serves_after`); a fault holds only when every original kept its
invariants and that topic served again.

| Fault | Kind | What actually happens |
|---|---|---|
| `worker_crash` | real process | the fixture worker SIGKILLs itself after its native commit and first text |
| `gateway_restart` | real process | the Gateway is SIGKILLed during an active turn and the same binary is started again; the successor must serve within `--restart-budget` (default 10 s) |
| `telegram_restart` | real socket (fake Bot API) | the fake Bot API server is shut down during a turn (connection refused) and restarted on the same port |
| `acp_reconnect` | simulated | the ACP fixture reports a dropped and re-established native connection inside its turn; the Gateway only sees a delay |
| `quota_refusal` | simulated | the worker returns `not_submitted` `claude_account_limited` before any native write; the Gateway's real retention and redelivery run |
| `expired_permits` | simulated | the body-status transport reports a non-ok integrity for a window, then renews; the Gateway's real body verification and redelivery run |
| `deploy_rollback` | real process | rollout fence armed through owner control, the Gateway SIGTERMed with an active turn, a candidate copy of the binary started from another release directory, `cut_recovery.py snapshot/recover` run, the deploy canary checked, then rolled back to the previous path the same way; an original sent during the fence must be admitted by the successor |

"Real" means an actual process or socket boundary fails; "simulated" means the
fixture reports the condition through the protocol and the Gateway's real
handling of that report runs. No real provider quota, real permit expiry or
real ACP connection is involved.

## Invariants

Checked for every original:

- `lost_original`: the Gateway holds no record of it (no ingress row, or its
  delivery status says it was not retained);
- `unsafe_replay`: the native side committed the same original more than once;
- `partial_marked_complete`: the delivery status reports `published` with
  nothing left to do while the complete reply never became visible;
- `no_visible_status_or_reply`: neither the reply nor any status message reached
  the human surface by the deadline (`--steady-seconds`, `--settle-seconds`); a
  reply that arrives later is reported as outcome `complete_late`, and the
  violation stays;
- `reply_without_native_terminal`: a "complete" reply that the native side never
  produced.

`steady_state_invariants` counts ordinary traffic only; `invariants` counts
every original including faulted ones, and each fault record lists its originals,
outcomes, delivery status and violations.

## Bounds

- `--hours` hard maximum duration (default 0.25; smoke caps it at 0.1);
- `--max-writes` counted writes (originals, Bot API writes, log records), `--max-originals`;
- `--max-state-mb` private state size, checked every loop;
- size-rotated logs (`--log-max-bytes`, `--log-backups`) for the soak and for the
  Gateway's own output; per-original worker event files are deleted when settled;
- disk floor (`--disk-floor-percent`, `--disk-floor-gb`, the smaller wins; default
  15 % or 100 GB) checked before start and every loop;
- a bounded fault topic pool (`--fault-pool`); a fault whose topics are used is
  not injected again;
- the soak stops by itself on any bound, writes one JSON report (`--report`) and
  prints a short summary.

The isolated Gateway keeps the production lease of a live but silent owner
(`--instance-stale`, default 120 s): a Gateway that starts after its
predecessor was SIGKILLed takes the journal at once (see "Fixed findings").
Smoke shortens `cut_recovery.py`'s startup wait (`--recover-settle`, default
45 s as in a deploy). Both are recorded in the report's `bounds`.

## Exit status and report

Exit 0 when steady traffic kept every invariant, every fault was injected and
the deploy canary behaved (verified on its zero-quota route, failed on a route
that never echoes, `not_configured` without a target). Fault findings are
reported under `faults` and `fault_invariants_held`; `--strict` turns them
into exit 3. The CI smoke runs with `--strict`: every fault below must hold.
CI also runs `--smoke --strict --faults= --canary-slot goose`, which runs the
canary twice through a Goose slot without a topic store, as the deploy canary is
configured on hosts that keep the Goose slot free.

## Fixed findings

The first smoke against master found four failures. Each is reproduced by the
fault named here (run it alone with `--faults NAME`) and fixed in the Gateway
or, where the finding came from the fixture, in the fixture:

- `worker_crash`: the next original to the same Claude topic stayed retained
  (`topic_native_session_unavailable`) because the crashed turn left the
  native session without a verified writer boundary. Gateway kills and reaps
  the whole process group of a pipe worker that fails; it now records that as
  the writer's retirement (`proof: process_group_reaped`). The crashed
  original stays uncertain and is never replayed; the next distinct original
  resumes the same native session.
- `gateway_restart` and `deploy_rollback`: the original was reported
  `published` while its reply never looked complete. The Gateway's rollout
  continuation had resumed the native session and published that session's
  answer to the original; the fixture answered the continuation without
  knowing the original, so the reply lacked it. The fixture session now
  remembers its original. A successor Gateway additionally stops any pipe
  worker group its departed predecessor left running (registered beside the
  journal while it runs) before it recovers or continues a turn, so a
  continuation never meets a second writer when the process was not run under
  a control group that already does this.
- `telegram_restart`: a reply sent while the Bot API was unreachable was
  marked uncertain and never shown. A request whose connection to Telegram
  could not be opened provably sent nothing, so its reply part is released
  (earlier acknowledged parts keep their receipts), and the same reply is
  published again every 5 s until Telegram answers. A lost response after the
  request was written stays uncertain and is not repeated.
- `gateway_restart` with the production lease: a Gateway started right after
  SIGKILL could not open the journal for up to 120 s ("already owned by live
  instance"). Each owner now records its process identity (boot, PID
  namespace, PID and start time). On the same boot and namespace, an owner
  whose process exited (or whose PID now names another process) is taken over
  at once; a live owner, another host or a predecessor without the record
  keeps the lease rule.

The report (`daimon-gateway.parity-soak/v1`) holds `routes` (outcomes, Gateway
and direct distributions, added first-text p95 and the budget flag), `faults`,
`invariants`, `steady_state_invariants`, `canary`, `bounds` and `resources`
(originals, counted writes, Bot API calls by method, Gateway starts, journal,
state and log bytes, free disk at start and end, `model_calls`: 0).

## A 72 hour run

Measured on a 25 minute human-paced run (four routes, one original per route
every 20 s, seven faults): about 10 originals per minute, 5 counted writes and
3.3 fake Bot API writes per original, 7 MB of journal for 249 originals, logs
far below their rotation size, and about 130 MB for the two binary copies the
deploy fault uses. Extrapolated (an estimate, not a measurement) to 72 hours:
about 42,000 originals, about 210,000 counted writes (under the default
`--max-writes` of 500,000), a journal of roughly 0.6 to 1.2 GB (under the default
`--max-state-mb` of 1536 together with the binaries), logs capped at
`2 x log-max-bytes x (log-backups + 1)` (40 MB by default) and zero model calls.
Every non-Codex fault topic is an Interaction target and the Gateway accepts
at most 127 targets, so the fault pool is capped at 123 topics (122 with the
canary); use `--fault-every 2400` (109 faults) for 72 hours, or accept that
faults stop once the pool is used (`fault pool exhausted`). The disk floor stops the run before the shared filesystem gets tight. Choose a state
parent on a filesystem with a few GB free.
