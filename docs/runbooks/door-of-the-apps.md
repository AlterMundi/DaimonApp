# The door of a being for the apps (`daimon-reception`)

It takes the place of the part of the web that the apps of the person use. Until the Home
serves its path ("Use it"), the apps go on with the web, and nothing here touches it: both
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
   | `devices` | `folder`: the `grants_dir` of the web, the same one; `settings`: the TOML of the web, which says for whom and for what they stand, below |
   | `state` | a folder of its own, 0700: until where the apps were told, for the next process |
   | `accepts` | `entry`: its path in the Home (`/interaction/`), for a new device |
   | `alerts` | `person.json` of who watches the alerts. While the web watches them, leave it out |
   | `reads` | `command`, `voices`, `voice`: who reads aloud, and the voices with the file of each |
   | `sounds` | `folder`, `days`, `most`: where the recordings are kept, and the bounds of it |

   What an app may do is decided in one place (`Authority::may`), for each thing that it asks
   and again before what it waited for is given: to see a conversation, to write in the
   general one or in another, to leave a file, to hear. It is read each time from `settings`:
   its `origin`, `prefix`, `application_id` and the `home_origin` and `human_ref` of its
   `[shared_auth]`, which are what a device was accepted for; what that sign-in gives
   (`enabled`, `artifact_access`, `alerts_access`, `workspace_access`); and, in the settings of
   the Gateway that its `receiver_config` names, that the person is the paired one
   (`session_control.human_id`) and is let in (`startup_admin_ids`). Who changes one of them
   there changes it in the apps, with the device that they have, and no store of the Gateway
   is read for it. If they cannot be read, nobody is answered until they can. So the TOML of
   the web stays for as long as this door does, also once the web is gone.

   **How an app is cut.** The person takes its device back in their Home: what it asks next is
   refused. Only they have devices here, and only they accept one, signed in at their Home.
   `/deny` in Telegram is of who writes to the Gateway, and does not cut an app.

   An order (`/stop`, a stop phrase, `/resume`, another command) is for who serves the
   conversation, and no model reads it, also where no conversation was chosen; one that the
   conversation does not have is answered so, as in Telegram. `/cancel` is not done here, and that is
   said: it takes back what waits in the store of the Gateway. What the text names (`#Topic`) and what was chosen in the
   app are one and the same and there, or nothing is done and the person is told. What is of
   all the conversations at once (`/stop all`) is not taken here.

   There is nobody to write recordings down here: the conversation that takes one does, as
   it does with a voice message of Telegram (`voice` in its `entry.json`).
   **Which voice reads.** `reads.voices` are all that there are, each one a name and the file
   that says how it is made, or `{"made": FILE, "label": "Coral"}` if a person calls it in
   another way; `reads.voice` is the one of the beginning, and `reads.sample` what each one says
   to be heard (in the language of the home). With more than one the person hears them in the app
   and chooses; it is of the home, kept in `voice.json` of `state`, and reads on all their
   devices. `daimon-reception voice CONFIG` says which one it is and who chose it.
   **While the web of that home reads too**, `reads.route` is the file that it reads with
   (`[speech] binding` of its settings): that file is then the choice, for both. Who changes it
   by hand changes it for the apps, and the person in the app for the web. Choosing puts there
   what the file of that voice says, so after a voice is made in another way it is chosen again.
   It goes away with the web.
   **The daimon knows how it sounds**: in the folder of its general conversation (the `dir` of
   its `entry.json`), `ln -s STATE/voice.json voice.json`. Its entry tells it when a session
   opens, and once with the next thing that it reads if it changed: which voice, with which
   device the person chose it and when. A change by hand is seen at the next reading, and who
   made it is not known. Without the link nothing is said; an earlier release does not read it.
   Nobody else keeps a copy: another program that reads aloud in that
   home asks the door, or the choice goes to the home with that change. How each one sounds is
   made once and kept by the program that reads, until its file or `reads.sample` changes.
   **What the microphones of the house do not take twice.** While the person speaks to an app
   it says so here (`live.write`), and the module of the microphones reads it in
   `STATE/live.sock`, as the same user: it writes `{"read": ["dictating"]}` and gets a line
   with all that is so, at once and at each change. It is only in the memory of the door, ends
   by itself in 15 s unless it is said again, and a minute after the recording ended. Without
   it, or without the module, everything goes as before.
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

The door and the web do not know what was given by the other one: each has its own name for what
an app sends under an id (`door:ID`, `web:ID`), so the same message given by both is there
twice. What keeps that from happening is the app, which changes, in either way, with nothing
on its way or in doubt. Only the app knows what it has in doubt, so it is the app that changes, one by one:

1. An app that knows of the door is installed first. At each connection, with nothing on its
   way or in doubt, it looks for the door at `/app`, beside `/interaction`, and goes over to it
   if there is one. What it finds is kept, also when the app ends.
2. The proxy of the Home sends `/app/*` here, with the prefix taken off. `/interaction` stays as
   it is: apps before that one, and those with a message in doubt, go on with the web.
   An app that finds nobody at the door goes on with the web and says nothing. Once it went
   over, the door is its only way: then it is without connection, as with the web today.
   While the web is who watches the alerts, this door has none to tell, and the proxy sends
   `/app/api/gateway/v1/alerts` to the web, before the line of the rest: it knows the same
   devices, and the app asks for it as it does now. Nothing tells the app that one changed: it
   reads them again, while the person looks at it, before what it has is past its time.
3. No device is asked again. Who came by the door, about:

       bin/daimon-reception devices ~/.config/daimon-reception/door.json

   One line for each device that has access, with its name, its kind, `by` (`door` or `web`)
   and when it was used. `door` is that it asked the door for something that it may do, and was
   not used by the web since, within some hours: the use is written once a day for both. So
   one that went back to the web may not be seen, and a device that nobody uses stays in
   the list, since the access of an app does not end by itself: who does not use it takes it back at
   the Home. Nothing here says what an app has in doubt. It says whom to ask.
4. With all the devices in use seen at the door, and not before, and the person of each one
   saying that it works and has nothing waiting to be sent, the proxy sends here also
   `/interaction/api/gateway/v1*`, `/interaction/pair*`, `/interaction/assets/pair*` and
   `/interaction/api/interaction/access`, and the web may be turned off. New devices ask there.

## What the general conversation is called

The one whose `reception.json` says `"general": true` is called as the being, which is
`conversation.name` in its `entry.json`, unless the person gave it a name with `/rename`: that one stays. A title that was
taken from what was said first is no name. Its entry writes it in the index, and the door shows
what is there. `being` in the same file is not a name: it is the key of the body and of the
memory, and stays when a being is called in another way.

## Letting an app in by name

An app that asks to be a device waits for half an hour. Its person accepts it on the page that
the app opens, signed in at their Home. When they cannot, who takes care of the home lets it in
for them, with no step of theirs: the app that is waiting comes in by itself.

    bin/daimon-reception accept ~/.config/daimon-reception/door.json \
        --operator human:telegram:160773344 --authorization "Nicolás, run by CompAII"

- **Where**: on the machine where the door of that home is, as the user that it runs as. There
  is no way to do it over the network: who may run it could already write the devices.
  `home-sign-in approve NAME`, which lets a browser in at a home by the name of its person, does
  not come here yet: it is of the homes of the cluster, and is to find the home of that name and
  run there `accept CONFIG [CODE] --operator WHO [--authorization WORDS]`. Until it does, this one
  is run by hand on that machine.
- **What it says**: one line of JSON, and it ends well only with the first.
  `{"state": "accepted", "device": …}`: that one is in. `{"state": "choose", "waiting": […]}`:
  more than one waits and none was accepted; show the `label` and the hour (`asked`, in seconds)
  of each one, and say the `code` of the right one after the configuration. `{"state": "nobody"}`:
  nobody waits, or not with this code; the app has to ask again.
- **Who did it** is kept in the grant that it made, with the hour: the `operator`, who is named as
  for the sign-in (`human:telegram:…`); the user of the machine that ran it; and the words of
  `--authorization`, only as what was said. One that its person accepts on the page has none of it.
- **The home sees it**: its person on the page of their devices, with the operator, the day and the
  hour, where they take one back, and its daimon with `devices CONFIG`, in `approved`.
- **For whom**: always for the paired person of that home, and only while they are let in.
- **Asking needs no credential**, so the only one that waits may be of somebody else. Look at the
  `label`, the `code` and the hour of the one that was accepted, and say them to who asked for it.
  The `label` is what the app says of itself: it decides nothing. The person takes a device back
  on the page of their devices.
- `bin/daimon-reception asks CONFIG` only shows those that wait, 16 at most. They are kept in
  `asks`, in the folder of the door. Whether it is in, and who let it in, is said only by its
  grant, in the folder of the devices. One that is taken back does not wait again: its app asks anew.

It works for the apps that ask at the door. One that asks at the web waits in the web, and this
command does not see it.

## The way back

- **The address**: without `/app` in the proxy (it has to answer 404, not 502) the apps go back
  to the web by themselves. What was written by the door is in the same journals and the same
  stream, so the web shows it. An app with a message in doubt stays, and without connection,
  until the door is there or the person deletes that message.
- **The door alone**: `systemctl --user disable --now daimon-reception`. Without the
  `reception.json` no entry takes anything from it.
- **The release**: the one before does not have the program. Change the address first: the
  unit has nothing to start. Its entries serve with `reception.json` there, which they do not read. What the person
  wrote by the door and is not confirmed yet, also a recording that is not written down, is not
  given to them: they would give it a second time. It is kept beside the journal, `rollback-check`
  says how many there are, and this release takes them, once, when it serves again. An order
  (`/stop`) goes to the one that serves.
- **What does not come back by itself**: a conversation that was put away stays so in the
  store, and the web shows it in the list as the others; a recording that the door kept
  is in its folder, not in that of the web.

## What it does not serve

`topic.commands` and `request.*`, which are of the engine before; the live voice; and for
Holodeck, the context of the world, who it speaks with, and one room.
