# Process leases

A unit that a daimon starts has an owner, a purpose and an expiry. When the expiry comes its owner is told, once, and decides: renew it or stop it. Nothing stops it by itself. This holds for the user units that the harness of a conversation of the new core starts with `systemd-run --user`, and for those that such a unit starts. Nothing special has to be done for it.

It does not touch anything else: a unit that a person starts in a terminal, a service of the host, a unit from before.

## Use

```sh
DAIMON_LEASE=3d systemd-run --user --collect --description='Bench of the third model' ./bench.sh
daimon-lease list
daimon-lease renew UNIT 2d
daimon-lease stop UNIT
```

- **Owner**: the conversation whose harness started it.
- **Purpose**: `--description`, as it is. Without one, the file name of the program, when what stands in its place is a plain path: with an `=`, a `:` or any other character no part of it is kept. Of the rest of the command only the name of the unit is kept, as the rest may hold a secret.
- **Expiry**: `DAIMON_LEASE`, as `45m`, `8h` or `3d`. Without it, 24 h. At most 7 days each time.
- **Renewal**: `daimon-lease renew UNIT [TIME]`; without a time, as long as the last time. It is of the unit that runs, and fails where none does.
- **Stop**: `daimon-lease stop UNIT`. It ends the unit, and with a timer the service of its own, and waits for it. It says what it stopped, or why it did not. No file, output or folder is deleted. It is the act of whoever asks, so it asks nobody else: a conversation that waits for the unit is told of its end as of any other.

In a conversation both are for the units of that conversation. A person of the host can do them on any, from a terminal, with `scripts/units/daimon-lease` of a release.

When the time is over the conversation is told, once for each time that the unit was given, which opens a turn: what it is, since when, and the two commands. A unit that goes on after that is not told again: it is in the report until it is renewed, stopped or ended. An open wait for the unit changes none of this.

Only units have a lease. What `nohup`, `setsid` or `tmux` leave has none, and neither has a unit of another manager (`sudo systemd-run`, `-M`, `-H`).

## How it works

The release has a folder, `scripts/units`, that the entry puts first in the `PATH` of its harnesses and of nobody else. The `systemd-run` there asks `daimon-entry lease` for the arguments that go before the caller's, and then runs the next `systemd-run` of the `PATH`. A login shell sets `PATH` anew, so bash also reads `bash-env` of that folder (`BASH_ENV`), which makes `systemd-run` and `daimon-lease` functions. It never changes `PATH`: that may be what somebody set for the command.

The shells of the real CLIs keep this, tried with a stand-in for the model: Claude Code, Codex 0.177.4, agy, Muse 1.4.25 and the Antigravity SDK 0.1.24, each also with `bash -lc` inside the command. What the caller gives with `-p Environment=`, `--setenv` or `-p ExecSearchPath=` wins over what the wrapper adds, and a wrapper never runs that of another release. Claude Code copies the functions of a login shell to the shells of its commands, but not one whose name begins with `_`: so the two of `bash-env` call no other. Some units have no lease:

- In a login shell (Codex runs each command in `bash -lc`), or after a command that sets `PATH`, a unit that something else than bash itself starts: a script in Python or `sh`, or `env`, `timeout`, `xargs` or `exec` before `systemd-run`. A script in bash keeps the function.
- A Muse command with `login: true` runs in `sh -lc`, which sets `PATH` anew and reads no file of ours. It does not find `daimon-lease` either.
- A call with an option of `systemd-run` that this release does not know.

**If anything of this fails, the original runs with the arguments it was given**, whatever the helper had said. The unit then has no lease, and the daily report of `process-gc` lists it.

Each lease is one JSON file in `~/.local/state/daimon-lease/` (`unit_leases`), which the entries of the host share. The unit names the file (`Documentation=file:...`, shown by `systemctl --user status`), so another unit with the same name is never taken for it, and neither is a service that was there when a timer was put on it. The entry of the owner removes the file once the unit ended: when systemd says the state, the documentation and the run of the unit, and they say so. With any of them not said, the file stays for the next look.

That entry looks at its records every 10 minutes (`lease_check_ms`, `src/units.rs`). What it told is kept in its core, with the message. While it is down nobody is told: it tells when it is back. A record that cannot be read is left as it is, and the report names it.

The time that the person had everything paused (`/stop all`) is no part of a lease (`FlagStore::paused_ms`). `daimon-lease list` and the report show the hour without it.

`daimon-lease stop` asks systemd which run names the record, and then the manager to stop that run by its own id (`InvocationID`). A unit that took the name meanwhile is not touched.

**No entry stops a unit.** It did so in earlier drafts, a day after the notice, and could not do it without the risk of ending what somebody had just renewed or was waiting for. So work that nobody renews goes on until somebody stops it, in sight of its owner and of the report.

## The report

The probe `reaper_health` ([live probes](runbooks/rewrite-live-probes.md)) lists the units whose lease is over and that still run, with their owner and since when. That list is no failure. A record that cannot be read is one, as nobody is told of its unit, and so is a unit over its hour of which systemd does not say whether it runs. Each is named by its file, and the others are listed all the same.

| Setting of the entry | Default |
|---|---|
| `unit_leases` | `daimon-lease` in the user's state directory |
| `unit_shims` | `scripts/units` of the release. Without that folder there are no leases |

Nothing is installed: it comes with a release of the core, and goes back with it. The units go on, and their files stay for the next release that reads them.

## Tests

`tests/core_routes/unit_leases.py` runs it with real user units on the adapter of each harness; `crates/daimon-entry/tests/unit/units.rs` has the rules.
