# Process leases

A process that should outlive the turn that starts it (a server, a bench, a watcher, a tmux server) runs under a lease: an owner, a purpose and an expiry. This is the rule of failure class F17 and journey J17 (#1617, #1635). [`scripts/process_lease.py`](../scripts/process_lease.py) starts such a process and ends it when its lease does. It needs Python 3.11 and a systemd user manager of version 254 or later.

## Use

```sh
L=scripts/process_lease.py
python3 -B $L start --owner conversation:-100123:45 --purpose "preview server for the review" \
  --expires 8h --owner-pid 4242 --env PATH -- python3 -m http.server 8080
python3 -B $L list
python3 -B $L renew daimon-lease-0123456789abcdef --expires 8h
python3 -B $L stop daimon-lease-0123456789abcdef
```

Every command prints JSON. A refusal prints its reason to standard error and exits 1.

- **Owner**: `conversation:ID`, or `service:UNIT.service` for a systemd user service, which must be running.
- **Owner process** (`--owner-pid`, optional): binds the lease to one process, such as the session's adapter. When that process ends, the owner is gone. A conversation without it cannot be verified, so only the expiry ends its lease.
- **Expiry**: required, at most 7 days from now. `renew` sets a new one, again at most 7 days from now. After a session restart, `renew --owner-pid` names the new owner process; a renewal is refused while the owner is gone.
- **Command**: runs in the foreground. When its main process exits, systemd ends whatever it left behind, so use `tmux -D`, not a command that daemonizes itself. Its output goes to `journalctl --user -u UNIT`.
- **Environment**: the command gets the user manager's environment, not the caller's. `--env NAME` passes one variable on. Its value becomes a unit property that every process of this user can read: pass secrets in a file.

## Where a lease lives

Each lease is one transient unit, `daimon-lease-<16 hex>.service`, and one JSON record in `$XDG_STATE_HOME/daimon-lease/` (default `~/.local/state`). The unit has its own cgroup. Restarting the service that asked for the work does not touch it, and ending it reaches its whole process tree and nothing else. An id is never used twice.

The record is the authority, because only it holds renewals. The unit's environment carries the lease as it was at the start (`DAIMON_LEASE_ID`, `_STORE`, `_OWNER`, `_PURPOSE`, `_EXPIRES`; percent-encoded). `_STORE` is the record directory. Only commands that use that directory can renew, stop or reap the lease, so a caller with another `XDG_STATE_HOME` cannot end work whose renewals it does not see. A moved record directory no longer matches: its leases become `unknown`.

If a record is lost, nothing proves that the lease was not renewed. It is reported as `unknown` and never reaped: `renew` writes a new record (without an owner process unless `--owner-pid` names one), and `stop` ends it. `DAIMON_LEASE_NAMESPACE` changes the unit prefix and the record directory together; the tests use it to stay apart.

## The reaper

`process_lease.py reap [--grace 10m] [--dry-run]` runs once and prints one report:

| Key | Meaning |
|---|---|
| `stopped` | ended now, with the `reason`: `expired` or `owner gone` |
| `in_grace` | will end at `reap_after` unless it is renewed or its owner returns |
| `kept` | valid |
| `ended` | the process had ended by itself; its record was cleared |
| `failed` | could not be stopped; kept for the next run, and the command exits 1 |
| `unknown` | could not be decided, with the `error`; nothing ended, the record kept, and the command exits 1 |
| `would_stop` | with `--dry-run`, which changes nothing |
| `unleased` | transient units, and orphaned processes left inside other user units, with no lease here. Listed only, never signalled |

The grace period counts from the expiry, or from the first run that saw the owner gone, so a service restart does not end its work. Stopping sends SIGTERM to the unit's cgroup and SIGKILL after 10 seconds. The stop names the systemd invocation that was checked, not the unit: systemd looks it up by that id when it acts, so a unit that took the name meanwhile is not touched.

- **A reused pid** is not the owner: the lease keeps the process's boot id, pid namespace and start time.
- **A renewal or a start during a run** wins: each lease is decided from its current record under the lock that `start`, `renew` and `stop` also take.
- **A unit that only has our name** is not a lease: the id in its environment must match.
- **Missing evidence** never ends anything. An owner process is gone only when the boot id and the pid namespace can be read and the kernel confirms that the pid is free or reused. An owner service is gone only when systemd says it is `inactive` or `failed`. Otherwise the lease is `unknown`, even when it has also expired.

[`deploy/process-leases/`](../deploy/process-leases/) has an example service and timer. Nothing installs them. Start with `reap --dry-run`. On a host that also runs the `process-gc` reaper of the Skills repository, first add `daimon-lease-[0-9a-f]{16}\.service` to its `supervisors`: it reads the expiry from the unit's environment, which a renewal does not change.

## Tests

`python3 -B scripts/process_lease_test.py -v`. The rules run without systemd. The integration test starts transient user units in a namespace of its own and is skipped where there is no user systemd.
