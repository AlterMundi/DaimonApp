# The door of a being for the apps (`daimon-reception`)

It takes the place of the part of the web that the apps of the person use. Until the
address changes (step 5), the apps go on with the web, and nothing here touches it: both
read the same conversations, and both write in the same journals.

Nothing of this needs root but the address, which is in the proxy.

## Install it, with nobody using it

1. **The release** has `bin/daimon-reception` and `bin/daimon-stream`.
2. **Its settings**, `~/.config/daimon-reception/door.json`, 0600. A name that it does not
   know is refused. What is left out is not offered, and the app is told so.

   | Name | What it is |
   | --- | --- |
   | `person` | the paired person: the `human` of `entry.json` |
   | `index` | `being-stream.sqlite3`, beside the store of the Gateway |
   | `main` | the general conversation, `CHAT:THREAD` |
   | `listen` | `127.0.0.1:PORT`, a free one. Never another address: the proxy is what is seen outside |
   | `files` | the `flag_store` of the entries |
   | `devices` | `folder`: the `grants_dir` of the web, the same one; `origin`, `binding`, `human_ref`: as the web has them, or no device that is in goes on being so; `permits`: what the person may do now, below |
   | `state` | a folder of its own, 0700: until where the apps were told, for the next process |
   | `accepts` | `entry`: its path in the Home (`/interaction/`), for a new device |
   | `alerts` | `person.json` of who watches the alerts. While the web watches them, leave it out |
   | `reads` | `command`, `voices`, `voice`: who reads aloud, and the voices with the file of each |
   | `sounds` | `folder`, `days`, `most`: where the recordings are kept, and the bounds of it |

   `permits` names the two places where it is said what the person may do, and both are read
   at each request, as the web does: `settings`, the TOML of the web, of which its
   `[shared_auth]` is read (`enabled`, `artifact_access` for the files, `alerts_access`,
   `workspace_access` for the list of conversations); and `people`, `telegram.sqlite3`, with who
   is let in. Who turns one of them off there turns it off in the apps, with the device that
   they have. If they cannot be read, nobody is answered until they can.

   There is nobody to write recordings down here: the conversation that takes one does, as
   it does with a voice message of Telegram (`voice` in its `entry.json`).
3. **Who may give here what the person writes.** Beside the `entry.json` of each
   conversation (its `dir`), `reception.json`: `{"unit": "daimon-reception.service"}`, and
   in the general one `{"unit": "daimon-reception.service", "general": true}`. It is read at
   each submission, so no entry is started again. Without the file nobody gives anything.
   An earlier release does not read it. A Topic that opens by itself gets it from its model.
4. **Conversations that sleep.** Each entry tells the index its own when it starts. Those
   that have not started since are told once, by who has the list:
   `daimon-stream knows INDEX PERSON`, a JSON object on each line: `id`, `session`, `store`,
   `name`, and `native` and `status` where there are.
5. **The unit**, `crates/daimon-reception/daimon-reception.service`:

       bin/daimon-reception check ~/.config/daimon-reception/door.json   # it opens, and serves nothing
       systemctl --user enable --now daimon-reception
       curl -s http://127.0.0.1:PORT/v1/health

   `holes` and `late` of its health count what came to the index out of its time. They
   have to stay at zero.

When another release is `current` it ends by itself and its unit starts that one. What it
had taken goes on to its end first, also if the app went away: giving a message, keeping
a file, reading a part aloud. So its unit tells only the main process to end, and waits for up
to four minutes. Meanwhile the apps find nobody, and ask again.

## Try it with a real conversation

The app of a computer can be given another address, and a device that is in already is
known here too. Through `ssh -L`, with the address of the port: the list, a long
conversation, a file; then **the person** writes one message from there. It has to be once in
the conversation, answered once, with its original saying which door gave it and which client.
Then the same with one that sleeps, a file, and a recording.

## Use it

The proxy of the Home sends here `/interaction/api/gateway/v1*`, `/interaction/pair*`,
`/interaction/assets/pair*` and `/interaction/api/interaction/access`, and the rest to the web.
The prefix is taken off before, as now. No app changes, and no device is asked again.

## The way back

- **The address**: the lines of the proxy as they were. What was written by the door is in
  the same journals and the same stream, so the web shows it.
- **The door alone**: `systemctl --user disable --now daimon-reception`. Without the
  `reception.json` no entry takes anything from it.
- **The release**: the one before does not have the program. Change the address first: the
  unit has nothing to start. Its entries serve with `reception.json` there, which they do not read. A recording that
  was taken and not written down yet, the one before gives to the conversation as a file.
- **What does not come back by itself**: a conversation that was put away stays so in the
  store, and the web shows it in the list as the others; a recording that the door kept
  is in its folder, not in that of the web.

## What it does not serve

`topic.commands` and `request.*`, which are of the engine before; the live voice; and for
Holodeck, the context of the world, who it speaks with, and one room.
