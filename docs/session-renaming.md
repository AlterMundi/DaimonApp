# Session and topic renaming

Use `/rename <new name>` to update the Gateway session name and its Telegram
work topic. For a Codex topic, the command also renames the bound native
session. Names accept 1–128 characters on one line. The command starts no model
turn and can run while work is active. An ordinary private chat without topics
updates the session only.

The native operation is App Server `thread/name/set`, with `threadId` and
`name`. Codex owns persistence and native client notifications; the bridge does
not edit Codex's database or session index. The protocol is qualified against
Codex 0.160.0 and its
[native loaded/stored-thread rename tests](https://github.com/openai/codex/blob/rust-v0.160.0/codex-rs/app-server/tests/suite/v2/thread_name_websocket.rs).

Authorized human `forum_topic_edited` name updates also rename the bound
session in a Codex topic. An unbound Codex topic saves the selected title for
its first native thread. For a portable topic, a prior Codex session keeps the
title of its own conversation. Icon-only changes, bot echoes and environment
synchronization preserve explicit human titles.

There is no transaction spanning Codex and Telegram. The bridge stores human
intent first and reports each result separately. A timeout or API failure is
reported as unconfirmed; retry `/rename` with the intended title to reconcile
the surfaces. Repeated requests set the same name rather than generating new
sessions or replaying prompts. Deleting a bridge session removes its title
override. This implementation does not mirror later CLI name changes back to
Telegram or poll for them.

The local deployment must preserve input journals and existing native bindings.
Install the qualified binary at an idle boundary; retain the prior executable
for rollback and never restore an older conversation database over new input.


`/new` prepares the existing topic for a fresh native session on its selected
harness. For Antigravity and other portable routes that load by topic
generation, the next eligible original opens a new native ID. The previous
native session and retained turn records remain available. The command
itself starts no inference.
