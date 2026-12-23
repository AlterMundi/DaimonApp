# One update for every Topic

`ROOT/current` (`/srv/development/debian/releases/daimon-core/current`) alone says which release the Topics of the new
core run. An update is that one change:

```
R=/srv/development/debian/releases/daimon-core
python3 -I $R/current/scripts/core_topics.py status       # per Topic: release, why it has not crossed, since when
python3 -I $R/REL/scripts/core_topics.py check REL        # changes nothing
python3 -I $R/REL/scripts/core_topics.py update REL       # the same check, then `current` names REL
python3 -I $R/current/scripts/core_topics.py rollback     # to the release before the last update
```

Nobody restarts a Topic. Each running entry sees that `current` names another release, waits until its harness says that
it is at rest, asks that release whether it can start here, ends in order with status 75, and its unit starts it again
through `current`. The work is finished by the version that started it. A Topic where the new release cannot start, or
does not, stays on the one before or goes back to it by itself, and says so ([below](#when-a-release-does-not-start)).

`rollback` checks only the release it goes to, and `rollback REL` goes to another than the last one: a release that is
broken, whose files are gone or whose adapters do not start, never keeps a Topic. If `current` has lost the script too,
run REL's.

A release carries the script as `scripts/core_topics.py`, `bin/daimon-entry`, and a `release.sha256` that names every
file.

## A Topic's unit and files

```ini
# ~/.config/systemd/user/daimon-N.service
ExecStart=/srv/development/debian/releases/daimon-core/current/bin/daimon-entry %h/.local/state/daimon-N/entry.json
Restart=on-failure
KillMode=process
```

systemd's default start limit (5 starts in 10 s, 100 ms apart) is enough. With another `RestartSec`, its starts must fit
in the interval: `StartLimitBurst` x (`RestartSec` + 1 s) < `StartLimitIntervalSec`. Else a release that never starts
would be tried for ever, and no `status` would say `failed`.

`entry.json` and the MCP server lists name `ROOT/current/...` too, never a release. The entry resolves those paths once,
as it starts, to the release it runs; the lists are given to the harnesses as private copies in `DIR/run/`. So
the release before and the one after share no program, script or list while both run. An owner's edit of a list is still
taken up while the entry runs, with that release's paths. What a list names outside the releases (a DMK installation,
an owner's plugins) is not versioned here.

The relay's unit runs `current/scripts/telegram_relay.py`: a new relay is used when that unit is restarted, which this
does not do.

## What an update checks

`check` and `update` refuse, and change nothing, unless for every Topic:

- the files of the new release and of the one that runs are what their `release.sha256` names;
- both releases' own `daimon-entry check CONFIG` accept it, so the way back is looked at before leaving;
- systemd's effective unit starts `current/bin/daimon-entry`, with `KillMode=process`, a restart after status 75
  and after a start that fails (`Restart`, `RestartPreventExitStatus`, `SuccessExitStatus`), and a start limit that ends;
- a running entry was started through `current`.

The units are looked at again right before `current` changes.

`rollback` asks the same of the units and of the release it goes to; not of the one it leaves, nor of the running entries.
It moves every Topic of these releases or none: one whose unit would not start it again refuses it.

This is a look beforehand, so that a bad release reaches nobody. What decides is each Topic's own question, at rest.

A Topic is one of the user's `daimon-*.service` that starts `ROOT/*/bin/daimon-entry`, as systemd has it loaded, also a
disabled one. One that starts an entry of another place is an installation of its own when that place has its own
`current`, or when the unit is disabled and not running; otherwise `update` refuses, since nothing says what it follows.
`rollback` leaves every one of another place as it is, and names those that run. If the user
manager does not answer, nothing is done.

## Whether a release can start here

Only a start knows what it needs. `daimon-entry check CONFIG` is the first phase of the start itself, the same code that
every start of an entry runs first: it reads the configuration, the lists, the secrets and the owner's texts, runs each
adapter's `--check-config`, opens the stores and the core with this conversation (on private copies), and looks at the
sockets, the status address and the ready file as it will open them. It changes nothing. It also refuses a release that
lacks a file that the configuration or a list names of it, or an adapter: an entry would serve without those.

The Topic asks it when every session is at rest, with its workers still up and before anything is closed. Messages that
come in those seconds wait. If a turn begins meanwhile, the question is abandoned. What happened to a file while the
Topic was still at work does not matter: what counts is what is there then. After 60 s without an answer it stays.

## When a release does not start

A start that fails before it is ready is a crossing that did not happen. Until then an entry takes no message, starts no
worker and resumes no goal, so the one before goes on as after any restart.

- **The new release says that it cannot.** The Topic stays where it is, and serves.
- **It said that it could, and does not start** (it fails, dies, or is not ready in 120 s). The unit starts it again, and
  that process gives its place, with the same pid, to the release that left. The goal goes on once, and the messages that
  wait are answered.

In both, the person is told once in the Topic, `status` keeps the reason, and nobody tries that release there again,
whatever restarts the unit, until `current` is named anew. `update` does that each time, also with the release that is
already current: correct what is wrong, and run it again.

- **The one before does not start either.** The person is told that the Topic is down and why, straight through its
  relay; nothing is tried a third time, and the unit ends `failed`. `update` and `rollback` start it again.

What it goes by is `DIR/crossing.json`, which exists only during a crossing: the release that leaves, the one it leaves
for, and how far it came. It is written before the first question and removed when the new release is ready; which release
is in use is said by `current` alone. This is done by the first lines of the entry that `current` names. A release whose
program does not run even that much is refused by the check, which runs that program; if it stops running afterwards, the
unit ends `failed` and `rollback` starts it again.

Neither release sees to a file that is missing for both.

## What rest is

The adapter declares it, when the core asks (`close_at_rest`, contract 1.16): between turns of the core, never during
one. No answer in 30 s, or an adapter that cannot tell, is not rest. It is asked again when a turn or
work in the background ends, and every 10 s.

The harness that counts is the one the conversation is on now, which `status` shows in brackets, read from the entry
(`/v1/observe`). `entry.json` only names the first one: a Topic whose file says Antigravity and that was switched to Codex
follows Codex's row.

| Harness | What it is asked | It stays for |
| --- | --- | --- |
| Claude (`sdk`, `agent-sdk`) | its own `session_state_changed` and its list of background work | a turn, also one that ended work woke; a background command or subagent, by name. A Claude Code that does not say that it is idle stays |
| Codex | at that moment, over every thread it has loaded: the thread's status and its background terminals | a turn, a subagent, a command left running |
| Antigravity (its SDK and ACP), Muse, Goose | nothing yet | **always**: `its adapter cannot say whether it is at rest`. In this version these Topics cross only when a person restarts them at rest |

While it is asked, nothing is given to the session. Messages wait in the store and are served next, a person's first. A
continuation that a goal's harness asks for in that moment becomes the goal's one stored wake: one turn takes it, here
if the adapter stays or in the next process, and in both only once the entry has accounted for its journal again: a voice
that came meanwhile and is still being written down goes first. A delivery that nobody could confirm holds nothing; one that is being
sent does, until its receipt.

A turn that the harness opens by itself after it said that it is at rest withdraws the crossing: it is a turn like any
other, `status` says it, and Stop reaches it. The Topic is asked again when it is over. That also holds in the very moment
that its input closes: that turn is finished, however long it is silent before its first word, and its words are kept; the
worker takes nothing more, and another serves what waits after it. A Stop is confirmed there only when that turn has
ended, and ends it after its grace. (In that one moment Claude 2.1.354 refuses its own turn any tool whose hook nobody is
left to answer.) A worker that was told to leave, is still there after 60 s and did not say why is ended.

**What it does not see**, so such a Topic can be declared at rest and lose it in the restart:

- a scheduled wake-up of the harness (Claude's `CronCreate`, `ScheduleWakeup`, `/loop`): Claude Code 2.1.354 says
  that it is idle and lists none. The core's `goal_wait` is stored and survives;
- a process that a tool detached by itself (`setsid`, `nohup ... &`). `KillMode=process` leaves it running unless the
  harness's own supervisor ends it.

A Topic that has work in the background at every moment never crosses, whatever starts it, a goal included.
`status` says so with the name of the work and since when. There is no deadline and no way to force it: to
cross, end that work ([ways out](#ways-out)).

## `status`

```
current: core-B
  alpha: core-B (claude)
  beta: core-A (codex)  a turn runs, since 2026-12-22T16:42:48Z (for 0h01m12s)
```

Exit status 0 when every Topic runs `current` and its entry says so itself, 3 otherwise. The same is `GET /v1/release` on a Topic's status port:
`release`, `current`, `follows`, `why`, `why_since`, `since`, and `mcp_servers` when an edited list cannot be read.

`ROOT/updates.json` keeps the last 50 updates.

| It says | What to do |
| --- | --- |
| a turn runs; in the background: ... | nothing, or end that work |
| its adapter cannot say whether it is at rest | [ways out](#ways-out), last row |
| REL cannot start here: ...; REL did not start: ... | correct what it names and `update` to it again, or to another |
| its unit names a release, not `current` | the first crossing, below |
| not running: failed; ... did not start | correct it; `update` or `rollback`: both start it again. More in `journalctl --user -u daimon-N` |

## Ways out

An update never waits for a Topic to move the others, so for a time some run one release and some the other. Each
keeps its own store; the ones that they share must be readable by both releases meanwhile, which nothing here checks. No
way out below cuts a turn by itself, except a `/stop` that a person gives, and all of them are ours to take:

| What keeps them apart | All on the release before | All on the new one |
| --- | --- | --- |
| A Topic is busy for long | `rollback`: the others come back, each at rest; the busy one is there already and is not touched | end what `status` names: `/stop` in that Topic for a turn; for work in its background, which a Stop does not end, ask the Topic to end it or end that process. It crosses by itself then; `/resume` after a Stop |
| The new release does not start for a Topic, which went back by itself and serves | `rollback`: the same | correct what `status` names, and `update` to the same release again, or to a corrected one |
| Neither release starts for it: its unit is `failed` and the person was told | correct what `status` names, then `rollback`: it starts it again | the same, then `update` |
| Its adapter cannot say whether it is at rest | `rollback`: the same | once `status` no longer says that a turn runs, a person looks that nothing runs in its background and restarts its unit, which starts `current` |

After more than one update, `rollback REL` with the release that `status` shows for the Topic that is behind.

`rollback` needs nothing of the release that it leaves, nor an answer of the entries that run.

## The first crossing

An entry of a release before this one does not look at `current`, and its adapters do not know the question. Each Topic
is taken there once, by a person, at rest: stop its unit; write the unit, `entry.json` and MCP lists with
`ROOT/current/...` as above; `daemon-reload`; start it. `current` must name a release with this mechanism by then, and
`daimon-entry check CONFIG` of that release says beforehand whether it can serve those files. In that order: an older
entry that runs with `current` in its files would start the next release's adapters. `rollback` to a release before
this mechanism is refused (`cannot check it`); that way back is by hand, as the first crossing.

## Tests

- `crates/daimon-core/tests/crossing.rs`: every answer of the adapter (accepts, refuses, none, dies, accepts and wakes),
  with a person's message before, during and after, and a voice that is still being written down, under Stop, pause, wait
  and brake, with each store write failing in turn;
- `crates/daimon-entry/tests/unit/{crossing,start}.rs`: what each start does with a crossing, and that a check writes
  nothing;
- `tests/core_routes/topics_follow.py`: the production entry with the reference, Claude and Codex adapters, from two
  releases through `current`; U6 and U10-U13 are a release that cannot start, does not start, neither starts, a turn that
  wakes during the crossing, and a process left by the release before;
- `tests/core_routes/topics_update.py`: the command and two such Topics on a private systemd user manager; T6 and
  T7 are the ways out;
- `claude_checks.py` 9 and `kit_checks.py` K100: what each adapter calls rest.
