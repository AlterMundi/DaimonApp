# One update for every Topic

`scripts/core/core_topics.py` moves every Topic of the new core to a release in one operation, and back in one.

```
R=/srv/development/debian/releases/daimon-core
python3 -I $R/REL/scripts/core_topics.py check REL [--common FILE]    # changes nothing
python3 -I $R/REL/scripts/core_topics.py update REL [--common FILE]
python3 -I $R/REL/scripts/core_topics.py status                       # 0 all there, 3 some still cross, 1 needs a person
python3 -I $R/REL/scripts/core_topics.py rollback
python3 -I $R/REL/scripts/core_topics.py resume                       # restart crossings that nobody runs
```

It always runs from a release. A release must carry it as `scripts/core_topics.py`, beside
`scripts/telegram_relay.py`, and name both and `bin/daimon-entry` in its `release.sha256`.

## One source for each thing

| What | Source |
| --- | --- |
| Which release runs | the link `RELEASES/current`. Units, `entry.json`, MCP lists and relays name `current`, never a release |
| Which Topics there are | the installed units `~/.config/systemd/user/daimon-NAME.service` that start an entry. A unit that starts one in another way is an error, never skipped |
| A setting of every Topic | `~/.config/daimon-core/topics.json`, written only by `update --common FILE` |

The common file has two optional keys:

```json
{"entry": {"doctrine": "/path/DOCTRINE.md"},
 "mcp_servers": [{"name": "x", "command": "/usr/bin/env", "args": [], "harnesses": ["codex"]}]}
```

`entry` holds keys of `entry.json`; a server goes to the adapters whose harness it names. A setting that is there and,
different, in a Topic fails the check: it is kept in one place. `--common FILE` replaces the whole file, together with
the release, and the rollback restores both. Without it the file stays as it is.

To change one Topic only, edit its `entry.json` or MCP list and run `update` with the release that already runs: it is
checked, and that Topic alone restarts when it has no work.

## A Topic's units

```ini
# ~/.config/systemd/user/daimon-N.service
ExecStart=/usr/bin/python3 -I /srv/development/debian/releases/daimon-core/current/scripts/core_topics.py start %h/.local/state/daimon-N/entry.json
```

The relay keeps `current/scripts/telegram_relay.py`. `KillMode=process` is required.

`start` is what keeps releases from mixing. An entry reads the programs of its adapters once and starts them for as
long as it lives, so an entry given `current/bin/daimon-claude-adapter` would start the next release's adapter as soon
as the link moves. `start` takes the release of its own file, which the kernel resolved once when it was opened, writes
`run/entry.json` and `run/mcp-HARNESS.json` beside the Topic's `entry.json` with every `current` replaced by that
release and the common settings added, and becomes that release's `daimon-entry`. The files in `run/` are made at
each start; nobody edits them.

## What `update` does

1. **Check, for every Topic, before anything changes.** The release's checksums; each Topic's configuration as it will
   be, with the new release's own binaries (each adapter's `--check-config`, and the entry's `rollback-check`, which
   parses the configuration and opens private copies of the flag store and the Topic's store); every path in the release
   exists. If one Topic fails, nothing changes for any.
2. **Switch.** What will be replaced is kept in `~/.local/state/daimon-core-topics/updates/`, `current` moves, the files
   are written.
3. **Cross.** Each Topic gets a transient unit, `daimon-core-cross:NAME:...`, which restarts it once it has no work. No
   Topic waits for another, no person or model watches, and it does not depend on the command, its session or
   the turn it was typed in. From the switch on, *any* start of a Topic (a crash, a reboot, a person) is on the new
   release.

The first update also migrates a Topic whose files name a release. An entry that was started with `current` in its own
`entry.json` or MCP list, without `start`, is refused by the check: it would mix releases until it restarts. Name the
release it runs in those files and restart it once at rest.

## What counts as work

A Topic is restarted after two readings 3 s apart with none of these. What cannot be read counts as work.

- a turn not finished, or a delivery neither published nor uncertain (`/v1/observe`);
- a process under the harness that is not an MCP server or Codex's code-mode host, and what a supervised harness
  detached (the supervisor ends it with itself);
- a turn Claude opened by itself (background work ended): `/v1/observe` does not list it, so the session's own
  transcript is read too, and counts until its last message is a final one, an error or an interruption;
- a Claude subagent: its transcript, written since that Claude started, does not end in a final message, and the
  session's transcript has no later notice of its end;
- a Codex thread, the session's own or a subagent's: a rollout its process holds open whose last task event is
  `task_started`. (Codex opens no turn by itself in our Topics: its adapter interrupts one the core did not start.)

A transcript left without an end (a crash, a cut) holds nothing for ever: one of an earlier process does not count, nor
a Claude turn or subagent silent for 6 h. `status` says how long ago a turn's last message was.

`/v1/health` `processes` is not used: it lists the harness itself, which is there while the Topic is at rest.

A turn of the core that begins in the instant between the last reading and the stop is not cut: its worker keeps it to
its end and the next entry takes its outcome ([ADR 0009](adr/0009-production-adapters.md)). Limits: that is not shown for
a turn the harness opens by itself in that same instant; and what runs inside
Antigravity's own process without a turn of the core is not seen.

### A goal that chains turns

An active goal starts its next turn as the last one ends, so the idle moment would never come. While a crossing waits
for a turn, it asks the Topic's goal to take no *next* continuation: `goal-rest.json` in the Topic's `dir`, with an
end 30 s away that the crossing renews. The turn that runs goes to its end, messages are served, the goal stays
active and `/v1/observe` says why it waits; after the restart the core resumes it. If the update does not happen (returned,
crossing killed), the rest ends by itself within 30 s. With no turn left but other work under way the goal goes on,
so a long command does not hold it.

This needs an entry that reads `goal-rest.json` (#1888). An older one ignores it:
`status` then says `goal chains turns` until the goal pauses, waits or ends, or its session calls `goal_wait` for a moment.

## When a Topic does not open

A Topic must come back as good as it was: the release and configuration it should have, the session open, health ok, a
valid identity. If one that was open is not within 90 s, **every Topic goes back**, each when its work ends. It is said in
that Topic, in `deploy-log.txt` and by `status` until the next update. Returning only that one would need a pin, a second source for which release
runs, and would leave a Topic behind until somebody remembers it; what a check with the real binaries did not catch is
more likely the release than the Topic. The cost is one more restart, at rest, of those that had crossed.

It happens once per update. A Topic that was not open before the update never causes it, nor does an edit of one
Topic's files under the same release.

## Every state has a way out

| `status` says | What to do |
| --- | --- |
| waits for: ... | Nothing. To not wait, end that work, or `systemctl --user restart daimon-NAME` (this cuts it) |
| NO crossing runs | `resume` |
| an update was cut half way | `resume` puts back what it replaced; then `update` again |
| the update was returned | It names the Topic and why; `journalctl --user -u daimon-NAME`, then `update` with a fixed release |
| NOT open and healthy | `journalctl --user -u daimon-NAME`; then `rollback`, or `update` with a fixed release |
| stopped | It was stopped by somebody, and starts on `current` with `systemctl --user start daimon-NAME` |

`rollback` checks first that every Topic can run what it ran before. If the older entry cannot read a store that the
new one wrote, it changes nothing and says so: the way out is forward. The store as it was at rest before the last crossing
is in `~/.local/state/daimon-core-topics/stores/NAME/`; putting it back loses the turns since, so no command does it.
A file edited after the update is replaced by the rollback, and its text kept beside the record as `N.edited`.

A Topic installed after the first update names `start`, which releases older than this command do not have: the
rollback of that first update is refused while such a Topic is installed.

A held start (a conversation being moved here, R2) does not answer on its status port, so it is never restarted;
finish or abort the move first.

## Tests

`python3 -B scripts/core/core_topics_test.py -v` runs a private systemd user manager with its own home, releases and
Topics, and a fake entry and adapter. It touches nothing of the host's.
