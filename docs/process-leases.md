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
- **Renewal**: `daimon-lease renew UNIT [TIME]`, by the owner; without a time, as long as at the start. It is of the unit that runs, and fails where none does. An open `register_worker` that names the unit renews it by itself.

When the time is over the conversation is told, once for each expiry, which opens a turn. If nobody renews the unit in the 24 h after that, it is stopped, also when the conversation could not answer, as one that is stopped (`/stop`). Only time in which some entry was looking counts for those 24 h: a host that was off or a clock that jumps stops nothing at once. The Topic gets a receipt with the unit, its purpose, its owner and the hour. Whoever waits for the unit reads that it ended by expiry, and when. **Stopping is all**: no file, output or folder is deleted.

Only units have a lease. What `nohup`, `setsid` or `tmux` leave has none, and neither has a unit of another manager (`sudo systemd-run`, `-M`, `-H`).

## How it works

The release has a folder, `scripts/units`, that the entry puts first in the `PATH` of its harnesses and of nobody else. The `systemd-run` there asks `daimon-entry lease` for the arguments that go before the caller's, and then runs the next `systemd-run` of the `PATH`. A login shell sets `PATH` anew, so bash also reads `bash-env` of that folder (`BASH_ENV`).

The shells of the real CLIs keep this, tried with a stand-in for the model: Claude Code, Codex 0.177.4, agy, Muse 1.4.25 and the Antigravity SDK 0.1.24, each also with `bash -lc` inside the command. What the caller gives with `-p Environment=` or `--setenv` wins over what the wrapper adds, and a wrapper never runs that of another release. Some units have no lease:

- A Muse command with `login: true` runs in `sh -lc`, which sets `PATH` anew and reads no file of ours.
- A command that puts another folder with a `systemd-run` first in `PATH`, and then starts the unit from a program that is not bash.
- A call with an option of `systemd-run` that this release does not know.

**If anything of this fails, the original runs with the arguments it was given**, whatever the helper had said. The unit then has no lease: nobody stops it, and the daily report of `process-gc` lists it.

Each lease is one JSON file in `~/.local/state/daimon-lease/` (`unit_leases`), which the entries of the host share. The unit names the file (`Documentation=file:...`, shown by `systemctl --user status`), so another unit with the same name is never taken for it, and neither is a service that was there when a timer was put on it. **Only a unit that names its record is ever stopped.** A record goes when its unit ends by itself; that of one that was stopped stays 30 days, for who waited for it. Only who looks writes the record: `daimon-lease renew` writes a file beside it (`.renewal`), which every reader takes into account.

Every entry looks at the records each 10 minutes (`lease_check_ms`), one at a time (`src/units.rs`). The entry of the owner tells it and stops the unit. The owner reads a receipt that waits for it when it is back, for up to 30 days.

**A stop is one sequence, in one function, for each unit of the lease** (`Looker::stop`). It is written in the lease that it begins. Then comes the last question to systemd, the only slow one: that very unit has to name its record and to be the same run (`InvocationID`, or else the instant since when it is active) that was looked at. After its answer only files are read: the lease, for a renewal; what each entry waits for; and the pauses. If all of them say yes, the stop is sent. A renewal or a wait that is found there is kept, and the unit goes on.

**What cannot be read whole stops nothing in that round, and refuses nothing to anybody.** It may be a record, the file of an entry, the store of the pauses or the state of the unit. The reason is in the lease (`held`, which `daimon-lease list` shows) and in the log of the entry, and the probe `reaper_health` ([live probes](runbooks/rewrite-live-probes.md)) fails with it until all can be read. A record that cannot be read holds only its own unit. The file of an entry that cannot be read holds every unit whose time is over, as that entry may wait for any of them.

The lease keeps when a stop was begun, which decides nothing after a crash or an error, and when it was seen to end the unit: a receipt says "stopped" only of the second. A unit that ended by itself has no receipt; one that is gone after a stop that nobody saw through has one that says so.

**Two limits remain**, both in the instant between those last answers and the stop. It is some milliseconds on a host at rest and more on a loaded one, and nothing closes it:

- systemd stops by name. A unit of the same name that took the place of the one that was looked at right there is stopped instead.
- A wait or a renewal that comes right there, for a unit whose time was over a day before and whose owner was told, does not save it. An entry says what it waits for to the others within a second, not at once, so for a wait it is that much longer. It is longer too if the entry ends there and leaves its `systemctl` alive: until that one sends the stop. The wait is taken; the unit ends; whoever waits is woken and reads that it ended by expiry, with the hour, or that a stop by expiry had begun if nobody saw it end. The renewal fails, and names the stop and its hour. Start the unit again if it is still needed.

**What an entry waits for is known to the others.** Beside the leases each entry keeps a file (`entries/`) with the systemd unit it runs in, which run of it, and the units that its open waits are for. A `register_worker` or `goal_wait` for a unit is noted there once the core has taken it, and goes away once it is over. It is never refused because of a lease, and one that is refused for its arguments leaves nothing. No entry stops a unit that any of these names, also when the one that waits is down, and the lease is renewed in the hour before its end. A wait for the service of a timer renews the lease of the timer. An entry that runs on a release that does not write its file is not seen to wait.

**Another entry stops a unit only while the owner's entry is down**: its systemd unit is there, does not run, and its last run is the one that wrote the file. Then the other entry gives the same grace and an hour more, counted from its own first look. An entry that runs on any release is not down. One that went back to a release that knows no leases tells nobody and renews nothing, and once it is down nobody knows what it waited for, so its units go on and the daily report shows them. So does a unit of an entry that has no systemd unit, or no longer.

**While the person has everything paused (`/stop all`) no time counts**, of the lease or of the grace, and nobody is told or stopped. Each look asks the store of the pauses how long they stood (`FlagStore::paused_ms`, for the owner), so it is the same for an entry that does not serve the owner, for a pause that nobody looked at and after a restart, and none is counted twice. A pause that the owner's Topic was taken out of (`/resume` there) counts until then. While the store cannot be read, the lease stays as it is. `daimon-lease list` shows the hour without the pauses since the lease began.

| Setting of the entry | Default |
|---|---|
| `unit_leases` | `daimon-lease` in the user's state directory |
| `unit_shims` | `scripts/units` of the release. Without that folder there are no leases |
| `unit_grace_ms` | 24 h |

Nothing is installed: it comes with a release of the core, and goes back with it.

## Tests

`tests/core_routes/unit_leases.py` runs it with real user units on the adapter of each harness; `crates/daimon-entry/tests/unit/units.rs` has the rules.
