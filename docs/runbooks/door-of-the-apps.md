# The door of a being for the apps (`daimon-reception`)

It takes the place of the part of the web that the apps of the person use. Until the Home
serves its path ("Use it"), the apps go on with the web, and nothing here touches it: both
read the same conversations, and both write in the same journals.

Nothing of this needs root but the address, which is in the proxy.

**It is installed and off until every release on the host knows it.** One from before the
door would give a second time what it was given and nobody confirmed. So while one of them
is installed, or serves a conversation, or that cannot be known, no entry takes anything
from a door: the person is told which release it is, and nothing is written. Who keeps the
releases retires it (`daimon-release retire REL`), and then the door may be turned on. It is
the same look that what a microphone heard waits for
(`crates/daimon-engine-flag/src/installed.rs`).

**New devices are accepted by the web**, also once the door is on, until the page, the list of
the devices and the way to take one back are served here, all three in one act: two that
write the same permissions do not know what the other one has half done. So leave `accepts`
out of the settings until then.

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
   | `accepts` | leave it out for now, above: no new device asks here |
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
   refused. Only they have devices here. A new one is accepted in the web, as now.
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
   that says how it is made; `reads.voice` is the one of the beginning. What else there is goes
   in `voices.json` **beside** `door.json`, each part only if it is needed: `{"labels": {"coral":
   "Coral"}, "sample": "Hola…", "route": FILE}`. `labels` is how a person calls a voice, and
   `sample` what each one says to be heard (in the language of the home). A release from before
   the 30th does not read that file, and does not open with any of it in `door.json`.
   With more than one voice the person hears them in the app
   and chooses; it is of the home, kept in `voice.json` of `state`, and reads on all their
   devices. `daimon-reception voice CONFIG` says which one it is and who chose it.
   **While the web of that home reads too**, `route` of `voices.json` is the file that it reads
   with (`[speech] binding` of its settings). Choosing puts there what the file of that voice
   says, if it is of the provider that the web reads with, so after a voice is made in another way it is
   chosen again. One of another provider is never put there: the web has it apart
   (`[speech_openai]`), does not start with it in that place, and goes on with its own. Who
   changes that file by hand, later, chooses for the apps too. Where that file or the choice
   cannot be read nothing is read aloud until it can, or the person asks for a voice by its
   name. It goes away with the web.
   **The daimon knows how it sounds**: in the folder of its general conversation (the `dir` of
   its `entry.json`), `ln -s STATE/voice.json voice.json`. Its entry tells it when a session
   opens, and once with the next thing that it reads if it changed: which voice, with which
   device the person chose it and when. A change by hand is seen at the next reading, and who
   made it is not known. Without the link nothing is said; an earlier release does not read it.
   Nobody else keeps a copy: another program that reads aloud in that
   home asks the door, or the choice goes to the home with that change. How each one sounds is
   made once and kept by the program that reads, until its file or `sample` changes.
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

## The history of before, and its limits

`scripts/topic/seed_being_index.py` brings to the index what the old Gateway had, once in each
house (`plan`, then `apply`; it says what it does at its head). It writes what the source
recorded: what was not recorded is not said.

- **Who sees it.** Every document that it makes is for the paired person alone. What was said
  before in a conversation of a group is seen in the app by them and by nobody else: the others
  have it where they had it. `plan` counts, by conversation, what the old web showed to another
  person, and where there is any `apply` writes nothing until it is decided.
- **Before the door of a house is opened, `check` ends with 0 and `left to their entries` is empty: both.**
  Neither of them says it alone: with rows still left to their entries `check` can end with 0, and once the entries
  have put theirs it can find one that has not the words of its source. What an entry wrote, or puts
  in the index as it starts, is its own, and the pass leaves it out. Where an entry did not start
  on this release yet, its rows are not in the index, and the door would not show them. So: that entry
  has started on this release, and then `seed_being_index.py check STORE` ends with 0 and says `"left to their entries": {}`.
- **Where its words are.** Every row that the pass writes with words or files has a document of its
  own. None is said to be one that the core had: where the core had the same words, the being finds
  them twice in its own record (`seen twice`). A row that an entry wrote stays as it wrote it; only where it does
  not say where the words are of what went over Matrix, the pass says it (`its place filled`).
- **Who wrote it** is not said of any row that the pass writes: `author unknown`, for an app and in the
  record of the being. What the old record said is beside it as data, in `recorded`
  ([the contract](../gateway-client-api-v1.md)). Nothing is inferred.
- **What is there twice.** An answer that the old engine published again in the general is left out where
  the row of its very turn is in the same conversation with the same words (`published again`).
  Nothing else is joined: what the record has twice, as a notice that was repeated, is there twice.
- **Where it lives.** A row that is of another conversation now goes there, and what the pass had
  written of it in the earlier one is taken away once the index says so. Where that core is open,
  `apply` says how many stay and ends with 3: another run does the rest.
- **Files that only the source's table names** (`only in their table`) are counted apart: their rows
  do not link them, so the app cannot open them and nothing keeps them: a staged one goes after its
  30 days.
- **How much it is.** Measured on a copy of one house (02/01/2027), in about 130 s: 158,238 rows, of which 6,705
  are text and 142,568 in the index. Of these, 28,701 are as an entry wrote them (of 146 the pass says where
  the words are), 44,370 have a document of their own (`seen twice`: 34,121) and 69,497 have nothing to
  read. Left out: 7,813 that two entries put as they start on this release, and 1,152 published again.
  Of those that the pass wrote, also as text, the record said `human` of 10,920, `authored` of
  4,860 and `peer` of 11; of 32,288 with something to read it said nothing. The rows name 73 files, 89 MB. Another 341 rows have files in their source's
  table only, all of them there yet. The old web had shown nothing to another person.
- **The block for the machine** that an answer ended with is not in its words, as it was not in what
  was published; where the links did not have it as `claim` they have it as `block`.

## The files that rows name

They are in `FLAG_STORE.kept`, for as long as the row that names them: a second name of the file, and no
copy, so it has to be in the same file system as `FLAG_STORE.files`. How much they take, and how
much of it no row names any more:

    bin/daimon-reception files ~/.config/daimon-reception/door.json
    bin/daimon-reception files ~/.config/daimon-reception/door.json let-go   # those that no row names go

Past 5 GB the entries say so in their log, each hour, and remove none.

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
   Each request of an app says how much of the contract it understands (`x-client-understands`,
   `v1::UNDERSTANDS`), and the door answers 426 to one that understands less than it serves
   (`SERVES` in `serve.rs`) or says nothing. That app goes on with the web, or goes back to it,
   without a word. A change of the door that an app already published would not understand raises
   both numbers, in that change. Only where stands a message that it gave here is still told to
   an older one, so that nothing in doubt keeps it here.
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
   `/interaction/api/interaction/access`, and the web may be turned off. Not before new devices
   are accepted, listed and taken back here (above). An app that says nothing of what it
   understands (before 0.3.14) has no way in from then on.

## What the general conversation is called

The one whose `reception.json` says `"general": true` is called as the being, which is
`conversation.name` in its `entry.json`, unless the person gave it a name with `/rename`: that one stays. A title that was
taken from what was said first is no name. Its entry writes it in the index, and the door shows
what is there. `being` in the same file is not a name: it is the key of the body and of the
memory, and stays when a being is called in another way.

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
- **The release**: one from before the door is not installed while the door is in use, and with
  one there nothing is taken. Who has to go back to one changes the address and
  turns the door off first, lets each conversation answer what it was given, and then
  installs it: it has no such program, and its entries serve with `reception.json` there,
  which they do not read.
- **What does not come back by itself**: a conversation that was put away stays so in the
  store, and the web shows it in the list as the others; a recording that the door kept
  is in its folder, not in that of the web.

## What it does not serve

`topic.commands` and `request.*`, which are of the engine before; the live voice; and for
Holodeck, the context of the world, who it speaks with, and one room.
