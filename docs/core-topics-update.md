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
it is at rest, ends in order with status 75, and its unit starts it again through `current`. The work is finished by the
version that started it.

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
- both releases' own `daimon-entry check CONFIG` accept it: the configuration with their paths, every adapter's
  program and its `--check-config`, the MCP lists, the secrets' custody, the owner's texts, the store (a private copy)
  and the harness the conversation is on, that is, what a start reads (the seed only while there is no first session); and every file of the release that the configuration or a list names is there. So the way back is checked before leaving;
- systemd's effective unit starts `current/bin/daimon-entry`, with `KillMode=process`, a restart after status 75
  (`Restart`, `RestartPreventExitStatus`, `SuccessExitStatus`) and a start limit that ends;
- a running entry was started through `current`;
- nothing that its next start opens changed since it was checked, and its unit is still like that: both are looked at
  again right before `current` changes.

`rollback` asks the same of the units and of the release it goes to; not of the one it leaves, nor of the running entries.
It moves every Topic of these releases or none: one whose unit would not start it again refuses it.

**One value says what a start opens**: `sources` in the answer of `daimon-entry check CONFIG`, and alone, without the
check, in `daimon-entry sources CONFIG`. It is a digest of the entry's program, the configuration, every file that it
names and every file that its MCP lists name, each by the path that the start uses: where that leads through its links,
whether it is a link, its type, mode, owner and content (above 4 MiB, size and times; of a directory or a database, no
content: a running Topic writes them). The answer of a check, the entry's permission to leave and the last look of
`update` and `rollback` are that same value, each time from the release that would start; nothing else is compared. A
named file that some program keeps rewriting makes the check be repeated, and `status` says so.
What is not in it: the content of the plugins' directories, which a start checks one by one and leaves out if bad, and
what the harnesses read of their own.

The entry then asks the new release again before it leaves. Only an answer that it finished and that accepts is a
permission, and only for that value, the harness of the conversation and `current`. Any change ends the permission at
once, and the new release is asked again. The refusal is its reason in `status`, and the check is repeated each minute.

A Topic is one of the user's `daimon-*.service` that starts `ROOT/*/bin/daimon-entry`, as systemd has it loaded, also a
disabled one. One that starts an entry of another place is an installation of its own when that place has its own
`current`, or when the unit is disabled and not running; otherwise `update` refuses, since nothing says what it follows.
`rollback` leaves every one of another place as it is, and names those that run. If the user
manager does not answer, nothing is done.

## What rest is

The adapter declares it, when the core asks (`close_at_rest`, contract 1.14): between turns of the core, never during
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

A turn that the harness opens by itself in the very moment it is being closed is finished, however long it is silent
before its first word; its words are kept. So is one that Claude did not announce: the end of a task after its `idle`
counts as activity until Claude says that it is idle again. While the adapter waits for that, `status` says that the
worker accepted to end and finishes what its harness still does. An adapter that accepted takes nothing more, so its
word holds whatever `current` does meanwhile: silent for 60 s, its worker is ended and another one serves what waits.

**What it does not see**, so such a Topic can be declared at rest and lose it in the restart:

- a scheduled wake-up of the harness (Claude's `CronCreate`, `ScheduleWakeup`, `/loop`): Claude Code 2.1.354 says
  that it is idle and lists none. The core's `goal_wait` is stored and survives;
- a process that a tool detached by itself (`setsid`, `nohup ... &`). `KillMode=process` leaves it running unless the
  harness's own supervisor ends it.

A Topic that has work in the background at every moment never crosses, whatever starts it, a goal included.
`status` says so with the name of the work and since when. There is no deadline and no way to force it: to
cross, end that work.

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
| REL cannot serve this topic: ... | correct the Topic's files, or `update` to a release that can |
| its unit names a release, not `current` | the first crossing, below |
| not running: failed | `journalctl --user -u daimon-N`; `rollback`, or `update` to a good release: both start it again |

## The first crossing

An entry of a release before this one does not look at `current`, and its adapters do not know the question. Each Topic
is taken there once, by a person, at rest: stop its unit; write the unit, `entry.json` and MCP lists with
`ROOT/current/...` as above; `daemon-reload`; start it. `current` must name a release with this mechanism by then, and
`daimon-entry check CONFIG` of that release says beforehand whether it can serve those files. In that order: an older
entry that runs with `current` in its files would start the next release's adapters. `rollback` to a release before
this mechanism is refused (`cannot check it`); that way back is by hand, as the first crossing.

## Tests

- `crates/daimon-core/tests/crossing.rs`: every answer of the adapter (accepts, refuses, none, dies), with a person's
  message before, during and after, and a voice that is still being written down, under Stop, pause, wait and brake, with each store write failing in turn;
- `tests/core_routes/topics_follow.py`: the production entry with the reference, Claude and Codex adapters, from two
  releases through `current`;
- `tests/core_routes/topics_update.py`: the command and two such Topics on a private systemd user manager;
- `claude_checks.py` 9 and `kit_checks.py` K100: what each adapter calls rest.
