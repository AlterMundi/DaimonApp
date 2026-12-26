# Process leases

A unit that a daimon starts has an owner, a purpose and an expiry, and does not go on past it unless somebody renews it. This holds for the user units that the harness of a conversation of the new core starts with `systemd-run --user`, and for those that such a unit starts. Nothing special has to be done for it.

It does not touch anything else: a unit that a person starts in a terminal, a service of the host, a unit from before.

## Use

```sh
DAIMON_LEASE=3d systemd-run --user --collect --description='Bench of the third model' ./bench.sh
daimon-lease list
daimon-lease renew UNIT 2d
```

- **Owner**: the conversation whose harness started it.
- **Purpose**: `--description`. Without one, the name of the program. Nothing else of the command is kept or shown, as it may hold a secret.
- **Expiry**: `DAIMON_LEASE`, as `45m`, `8h` or `3d`. Without it, 24 h. At most 7 days each time.
- **Renewal**: `daimon-lease renew UNIT [TIME]`, by the owner; without a time, as long as at the start. An open `register_worker` that names the unit renews it by itself.

When the time is over the conversation is told, once for each expiry, which opens a turn. If nobody renews the unit in the 24 h after that, it is stopped, also when the conversation could not answer. Only time in which some entry was looking counts for those 24 h: a host that was off or a clock that jumps stops nothing at once. The Topic gets a receipt with the unit, its purpose, its owner and the hour. **Stopping is all**: no file, output or folder is deleted.

Only units have a lease. What `nohup`, `setsid` or `tmux` leave has none, and neither has a unit of another manager (`sudo systemd-run`, `-M`, `-H`).

## How it works

The release has a folder, `scripts/units`, that the entry puts first in the `PATH` of its harnesses and of nobody else. The `systemd-run` there asks `daimon-entry lease` for the arguments that go before the caller's, and then runs the next `systemd-run` of the `PATH`. A login shell sets `PATH` anew, so bash also reads `bash-env` of that folder (`BASH_ENV`).

The shells of the real CLIs keep this, tried with a stand-in for the model: Claude Code, Codex 0.177.4, agy, Muse 1.4.25 and the Antigravity SDK 0.1.24, each also with `bash -lc` inside the command. What the caller gives with `-p Environment=` or `--setenv` wins over what the wrapper adds, and a wrapper never runs that of another release. Some units have no lease:

- A Muse command with `login: true` runs in `sh -lc`, which sets `PATH` anew and reads no file of ours.
- A command that puts another folder with a `systemd-run` first in `PATH`, and then starts the unit from a program that is not bash.
- A call with an option of `systemd-run` that this release does not know.

**If anything of this fails, the original runs with the arguments it was given.** The unit then has no lease: nobody stops it, and the daily report of `process-gc` lists it.

Each lease is one JSON file in `~/.local/state/daimon-lease/` (`unit_leases`), which the entries of the host share. The unit names the file (`Documentation=file:...`, shown by `systemctl --user status`), so another unit with the same name is never taken for it, and neither is a service that was there when a timer was put on it. **Only a unit that names its record is ever stopped.** In doubt nothing is stopped, and the daily report shows it. A record goes when its unit ends.

Every entry looks at the records each 10 minutes (`lease_check_ms`), one at a time (`src/units.rs`). The entry of the owner tells it and stops the unit. The owner reads a receipt that waits for it when it is back, for up to 30 days.

**Another entry stops a unit only while the owner's entry is down**: its systemd unit, whose name the owner's entry writes in the lease, is there and does not run. Then the other entry gives the same grace and an hour more, counted from its own first look. An entry that runs on any release is not down. One that went back to a release that knows no leases tells nobody and renews nothing, so its units go on and the daily report shows them. So does a unit whose lease names no entry, as in the first 10 minutes, or one whose entry has no systemd unit any more.

The entry of the owner writes in the lease whether an open `register_worker` is for the unit. A wait of another Topic renews the lease too, in the hour before its end. No other entry stops a unit with that mark. A wait opened less than one look (10 minutes) before the owner's entry went down is not in the lease yet.

**In this version a pause of everything does not stop the clock.** The rule is written and tested, but the pause itself is in #2032, and the two are not joined yet.

| Setting of the entry | Default |
|---|---|
| `unit_leases` | `daimon-lease` in the user's state directory |
| `unit_shims` | `scripts/units` of the release. Without that folder there are no leases |
| `unit_grace_ms` | 24 h |

Nothing is installed: it comes with a release of the core, and goes back with it.

## Tests

`tests/core_routes/unit_leases.py` runs it with real user units on the adapter of each harness; `crates/daimon-entry/tests/unit/units.rs` has the rules.
