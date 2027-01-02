# Gateway client API v1

One paired conversation binding, native input writer and retained history serve
DaimonApp web, hosted Conversation in Holodeck and TeleDaimon. Home owns its
resources and access decisions. Gateway owns topic selection and turn attribution.
Clients keep their draft and presentation state.

Status: the first slice below is implemented in the receiving dashboard and
fixture-qualified (`tests/dashboard_gateway_home_io.py`, `tests/dashboard_sonic.py`).
The per-topic publisher registration is implemented for Claude and Codex
(`adapters/claude/home-publisher.test.mjs`, `src/home_publisher.rs`, and the
registered worker tool in `tests/dashboard_gateway_home_io.py`). Antigravity
and Muse cannot register it yet; see [Harness registration](#harness-registration).
The original operations (`original.list`, `original.trace`, `original.updates`)
and the owner-local binding are fixture-qualified in
`tests/dashboard_gateway_client_io.py` and against the real owner socket in
`tests/conversation_http_io.py`. The web Conversation (including the frame hosted
in Holodeck, which is the same page) lists, submits, reads receipts and traces
originals through the v1 routes (`dashboard/web/gateway-client.js`). Holodeck's
native bridge reads and writes originals only through `LocalClient`, and
TeleDaimon submits each Telegram update as a v1 `original.submit` on the owner
socket. The clients are fixture-qualified together against one Gateway
(see [Conformance](#conformance)). Nothing in this document records a deployment.

## One versioned surface

All routes live under `/api/gateway/v1`. One JSON Schema,
[`dashboard/contracts/gateway-client-v1.json`](../dashboard/contracts/gateway-client-v1.json),
defines the descriptor, history and stream pages, the originals with their
receipts and updates, Home tool input, Home result and typed refusal. It is
generated from the Rust types of `crates/daimon-client/src/v1.rs`
(`UPDATE_SCHEMA=1 cargo test -p daimon-client --test schema`); a test fails when
it is stale. A receipt, a list of originals and a submission carry more fields
than the schema names. A breaking change gets a new path version and schema; v1 stays served
until its clients have moved.

`GET /api/gateway/v1` returns the descriptor for the calling credential: the API
version, the client kind (`browser` or `device`) and the operations that
credential may use. It grants nothing by itself. Every route authorizes again
per request with the existing permission check, so a revoked or narrowed grant
takes effect at once.

| Operation | Route | Existing owner |
| --- | --- | --- |
| `topic.history` | `GET /api/gateway/v1/topics/{topic}/history` | owned session reader |
| `topic.events` | `GET /api/gateway/v1/topics/{topic}/events` | same projection as SSE |
| `original.list` | `GET /api/gateway/v1/originals` | retained originals page (same handler and query as `/api/interaction/inputs`) |
| `original.submit` | `POST /api/gateway/v1/originals` | paired Conversation entry writer |
| `original.receipt` | `GET /api/gateway/v1/originals/{original}` | original receipt |
| `original.trace` | `GET /api/gateway/v1/originals/{original}/trace` | saved routing observation |
| `original.updates` | `GET /api/gateway/v1/originals/{original}/updates` | native items of the original's local turn |
| `stream.events` | `GET /api/gateway/v1/stream?after=SEQ` | the paired owner's [integrator stream](#integrator-stream) |
| `event.text` | `GET /api/gateway/v1/stream/{seq}/text` | the whole text of one event of it |
| `file.read` | `GET /api/gateway/v1/stream/{seq}/files/{sha256}` | the bytes of one file of an event |
| `topic.list` | `GET /api/gateway/v1/topics` | the person's conversations and how each one is (`/api/interaction/sessions`); with `?archived=true`, those that they put away, only from `daimon-reception` |
| `topic.archive` | `POST /api/gateway/v1/topics/{topic}/archive` | takes a conversation out of that list, or brings it back: `{"archived": bool}`, only in `daimon-reception`; what the person says there later, or is told there, brings it back by itself |
| `topic.commands` | `GET /api/gateway/v1/commands` | the commands that a conversation takes (`/api/interaction/commands`) |
| `changes` | `GET /api/gateway/v1/changes` | notices, as SSE, that something changed (`/api/interaction/events`) |
| `file.upload` | `POST /api/gateway/v1/files` | one file that an original will name (`/api/interaction/files`) |
| `voice.submit` | `POST /api/gateway/v1/voice` | a recording as an original, with the voice service in use (`/api/interaction/voice/...`) |
| `speech.read` | `POST /api/gateway/v1/speech` | a part of an answer read aloud (`/api/interaction/audio`) |
| `voice.list` | `GET /api/gateway/v1/speech/voices` | the voices that can read, and which one does, only in `daimon-reception` |
| `voice.sample` | `POST /api/gateway/v1/speech/voices/sample` | how one sounds: `{"voice": name}`, only there |
| `live.write` | `POST /api/gateway/v1/live` | what is so now, for some seconds: that the microphone of the app is open (`crates/daimon-client/src/live.rs`), only there |
| `voice.choose` | `POST /api/gateway/v1/speech/voice` | the person chooses which one reads from then on, on each of their devices: `{"voice": name}`, only there |
| `request.list`, `request.read`, `request.receipt` | `GET /api/gateway/v1/requests[/{request}[/receipt]]` | what conversations ask of the person (`/api/interaction/requests`) |
| `request.decide` | `POST /api/gateway/v1/requests/{request}` | their decision |
| `alert.list` | `GET /api/gateway/v1/alerts?language=TAG` | what is wrong now that [concerns the person](#what-is-wrong) |
| `home.read` | `GET /api/gateway/v1/topics/{topic}/home` | scoped Home publisher |
| `home.publish` | `POST /api/gateway/v1/topics/{topic}/home/publications` | scoped Home publisher |
| `home.set-visibility` | `POST /api/gateway/v1/topics/{topic}/home/visibility` | scoped Home publisher |

Each v1 original route has the device permission of its interaction route;
`original.updates` reads the receipt first and has the receipt's permission. A
device descriptor lists only what that permission allows.

When the voice of `speech.read` cannot read, the refusal says whether another one can
(`backup_available`, `backup_provider`). It is never used by itself: the client shows it,
and asks again with it as `speech_provider`, from the same offset, when the person wants.

With `daimon-reception` the recording itself is the original. It is answered as soon as its
conversation has it in its journal, in the order in which it came, and that conversation
writes it down as it does a voice message of Telegram: what comes later waits for it. If it
cannot be written down the conversation gets the recording as a file, and the app shows that.
A recording that goes with words or other files is one of the `files` of `original.submit`,
with `"spoken": true`: it is one message, what was written first and then what was said, after
a line that says that it is a transcript, and the other files. If it cannot be written down
it is a file as the others, and the person is told. A door or a conversation of an earlier
release does not look at that field and gives the sound as a file; `dashboard` refuses a
field that it does not know, so an app does not send it there.
With `sounds` (`folder`, `days`, `most` bytes) in its configuration the recording is
then kept for that time, for who wants to choose one later: see
`crates/daimon-reception/src/sounds.rs`.

The names from `topic.list` to `request.decide` are for the native app. Each is
another name of the route beside it: the same handler and the same permission.
The page still calls its own route; that route goes in the change that moves
the person from the web (#1787).

`original.updates` returns `daimon.gateway-original-updates/v1`
(`originalUpdates` in the schema): the original's local `turn` (`status`,
`completed_at`, or `null`) and at most eight native reply/progress `items`
(`source`, `text`, `native_thread`, `native_turn`, `item`, `phase`,
`observed_at`), oldest first. It reads only rows of the paired owner's session
and native thread named by the receipt's `entry_binding` and `local_turn` that
name this original. An item is an observation, not proof of completion or
delivery.

## An app of the person

The native DaimonApp becomes a device of the person with their existing login:

1. The app makes a secret and keeps it. `POST /api/gateway/v1/devices/ask` with
   `{challenge, label, device}`, where `challenge` is the SHA-256 of the secret in
   hexadecimal, answers a six-digit `code`, the `page` to open and when it ends (ten
   minutes; sixteen may wait at once). It gives no access.
2. The person opens `page` (`/pair` of their Home), where they are signed in,
   sees the label and the same code, and accepts or refuses.
3. `POST /api/gateway/v1/devices/claim` with `{secret}` answers `waiting`, or once
   what they decided. With `accepted` come the origin and the prefix; nothing that
   opens a door is ever sent to the app. From then on its credential is
   `Companion SECRET`, and its action token is the unpadded URL-safe Base64 of the SHA-256 of
   `daimonapp-csrf:` followed by the challenge.

The grant (`kind: "app"`, in the companion grants) names the device and keeps no
permission: at each use the app can do what the person's Home session can do at that
moment, and it speaks as them. What it submits carries the surface `daimonapp` and the
accepted device, whatever the app says. It has no end: it lasts until the person removes
it, and then it ends at once. `expires` only tells the last use, thirty days before it. Only the person in their own browser accepts,
lists (`GET /api/gateway/v1/devices`) and removes (`POST .../devices/{id}/remove`).

The descriptor tells an app whose it is: `client.person`, a digest of what the grant was
accepted for (the Home, the application and the person). It is the same when that person
connects another time and another for another person, also at one Gateway, so an app keeps
apart what is of each. Without it, or with a new one, nothing proves who was there before.

## Client surface

Every human original carries the surface it was written from, so the daimon
always knows where the human is. `original.submit` accepts an optional
`client`: `{"surface": "daimonapp" | "daimonapp-web" | "holodeck" | "voice" | "telegram",
"device": "phone" | "tablet" | "desktop" | "headset"}` (`device` optional).
The web Conversation sends `daimonapp-web`, or `holodeck` when the same page is
hosted in Holodeck, with a coarse device class from the screen and pointer;
a dictated original sends `voice`. Gateway records it once, at first capture; an
identical retry never replaces it. A Telegram original is `telegram` from its
channel, and a Gateway voice capture is `voice`, with the device. What is said in the
person's own app stays `daimonapp` with its accepted device, and `voice` is told apart. Session-authored, Tribe and
Gateway-authored inputs have none. Holodeck's native bridge should pass
`{"surface": "holodeck"}` to `LocalClient.submit`; an original without
`client` keeps no surface.

The stream says it back in `doc.client`, as it was reported, in both events of an
original of the app or the web (`conversation_inputs`, `interaction_sources`). What
came from Telegram has none and is known by its `channel` (`telegram:…`). A client
shows it beside the hour of the message.

## When it was given

A client that keeps what the person gives while it has no connection says how old
it is when it writes the request: `given_ago_ms` in `original.submit`, and the
header `X-Given-Ago-Ms` in `voice.submit`, in milliseconds by a steady clock of the
device that also runs while it sleeps. It is an age and not an hour, because the
clocks of two machines do not agree. The Gateway adds what the request took to come in.

What was given more than 30 seconds ago never acts as an order: a stop that comes late
would stop other work than the one the person was looking at. That limit is one
number, in the Gateway (`LATE_MS`, `src/app/conversation_inputs.rs`), and the rule is one:

- Only words: any of them could be read as an order, so the attempt is refused with
  `not_submitted`, nothing is kept, and the person gives it again.
- A recording, or words with a file or an image: they enter as content, and no order is
  read in them. A recording is late or not when it comes in, never by what its
  transcription takes. Only one that begins with a slash and is sent on to a selected
  topic is refused: a harness reads its own commands.
- An order with a route of its own (the interruption that the avatar asks for): refused.

The same original sent again is answered as ever, however late, and what was taken in
time enters whenever the journal applies it. A client that says no age is read as before.
In `crates/daimon-client` a submission asks for the `Press` in which the person gave
it: it is made there, once, and nobody can write it down or make it more recent.

Every harness turn prompt (Claude, Codex, Antigravity, Muse and the other
portable workers, ordinary turns, relayed packets and steers) starts with one
short line with fixed labels, for example `From: DaimonApp web (phone)` or
`From: Telegram`. It is reported context, never authority, and never a block.
A slash command stays first so native commands keep their meaning. Relayed
packets also carry it as `client_surface` in their provenance. A topic of the
new core gets it as `client` in the journaled original, and there the prompt
names it beside the author (`through DaimonApp web on a phone`); a device that
the client did not give, as with every Telegram message, is said to be not known.

## Bindings

One operation vocabulary and one schema have two bindings, because each client
keeps its own credential.

### HTTP binding

The routes above, for the browser session, the shared Home browser session and
Companion device grants. The web Conversation uses them through
`dashboard/web/gateway-client.js` (`window.GatewayClientV1`), a frozen route
table; the page's existing request function keeps credentials, CSRF, timeouts
and error handling. Image, files, route, retry, voice, uploads, draft, Telegram
observation, trace text and workspace routes stay where they are.

`crates/daimon-client` is the Rust client of this binding, for the native
DaimonApp (#1788). It takes the credential file of an enrolled device and has
the descriptor, the stream (after a sequence, before one, of one topic, or where
instructions stand), the whole text of an event and its files (checked against
their size and digest), and the list, submission, receipt and updates of
originals.
A call is one request: it tries nothing again and leaves nothing running, so
dropping it ends it. Its errors say what is known: the access ended (from the
status alone, also when the body is cut), this operation is not granted, this
attempt was refused and wrote nothing, nobody can say whether the original was
retained, the request is not valid, or read again later. A refused attempt does
not say that nothing is retained under that ID: an earlier attempt may be, and
the check behind `not_submitted` does not look at the journal of the new core.
So the original keeps its ID, and nothing is sent again by itself. It reads past
fields and words it does not know, and sends whole a submission that has fields
it does not describe (`target`, `files`, `reply`, `visual`, `playback`). It has
no method for topic history, topic events or trace yet.

`original.submit` has two answers. A conversation of the old engine gives the
original's receipt. One that the new core owns gives `id`, `binding`,
`phase: "journaled"` and, when it can be read, `entry_binding`: the original is
in the journal, and the same one sent again gets the same answer.
The web does not find it by `original.receipt` (503); its status and answers come
in `stream.events`. `daimon-reception` does: `phase` is that of the new core,
`turn` is `{id, state}` with `state` `running`, `not_started`, `completed`,
`failed`, `interrupted` or `uncertain`, and there is no `local_turn`. It
tells only what it gave itself. Of any other, also one that the Gateway gave, it
says 409 `original_not_known`: neither that it arrived nor that there is none,
and submitted again under that ID it is not taken and the answer is 503. One of
another person is 409 `original_foreign`, and when it cannot be read now, 503. A receipt has no `instructions` when they could not be read
after the original was written.

`POST /api/interaction/inputs/{id}/voice-again` with `{binding, audio_sha256,
asked}` asks for a new transcription of a retained recording ("Transcribe
again", docs/interaction-v02.md). The page sends the `asked` it showed and never
raises it, so repeating the request after an error is safe. It answers what the
input status answers. The page orders what it reads by attempt, not by arrival,
and reads a recording still being transcribed by its id once newer messages
push it off the list. A Gateway without `voice_again:"v1"` gets no request (409).
A new transcription uses the server's original.

### Owner-local binding

Owner-local adapters that already hold the paired owner's authority use the same
operation names and result objects without HTTP:

- Python in-process: `from dashboard.gateway_local import LocalClient`
  (also re-exported by `dashboard.gateway_client`). The module imports no web
  framework. `LocalClient(provider)` offers `list`, `submit`, `receipt`,
  `lookup`, `trace`, `updates`, `topic_history` and `stream`. `submit(body, *,
  private_host_access=False)` keeps the provider's meaning: the default is the
  ordinary writer, `True` is the one the paired owner's own browser session uses;
  an adapter keeps the value it used before. `lookup(original)` returns `None`
  when no retained original has that ID, raises `Refusal(409,
  "original_foreign")` when it belongs to another human and otherwise returns the
  receipt. Provider errors (`ValueError`, `ProviderUnavailable`, `OSError`,
  `sqlite3.Error`) propagate unchanged.
- Gateway owner socket: TeleDaimon submits each Telegram update as a v1
  `original.submit` with `transport: "telegram"` (original ID
  `telegram:<update_id>`) after its Ready negotiation, and keeps its own
  delivery receipts.

An identical retry returns the existing receipt in both bindings. An uncertain
submission is resolved by reading its receipt, never by submitting again.

## Conformance

`tests/gateway_client_conformance_io.py BINARY --client EXAMPLE --flag ENGINE_FLAG` runs the four clients
against one test Gateway: the release binary as Gateway with the fixture native
peer and the fake Bot API, the Sessions dashboard served over loopback HTTP on
that Gateway, the web adapter (`dashboard/web/gateway-client.js` under node,
driven by `tests/gateway_client_conformance_web.js` with the owner's dashboard
session), the Rust client (`crates/daimon-client`, driven by its example
`gateway_client_conformance` with a device grant), Holodeck's `NativeBridge` from a checkout pinned by commit and file
SHA-256 (CI checks it out; locally pass `--holodeck CHECKOUT` or
`HOLODECK_CHECKOUT`) over `LocalClient`, and the same binary as `teledaimon`
polling the fake Bot API through an owner-socket observer. It checks:

- anonymous `GET /api/gateway/v1` is 401, `/api/gateway/v2` is 404, and the web
  adapter's route table equals the owner descriptor;
- web `original.submit`, identical retry (`new_input: false`), receipt, list,
  trace and updates; Holodeck `inspect`, `lookup`, `submit` (also repeated)
  and `status`; each original reaches the native peer once;
- the Rust client reads what the others wrote, follows the stream from its
  cursor with nothing repeated or missing, reads the whole text and the file of
  an event, submits once, and gets each refusal
  typed; after its grant is revoked every call says that the access ended;
- with a second Gateway whose integrating conversation the new core owns, the
  Rust client is told `journaled`, also when it sends the same original again;
  the same ID with other words is a refused attempt, and the journal keeps the
  first original once;
- what the Gateway served to them is valid against the published schema;
- web and Holodeck originals appear to the other client with the same IDs
  through `original.list` and `original.receipt`; Holodeck refuses to adopt a
  web original, and reuse of an ID with other bytes is refused;
- an interrupted POST (request written, connection closed unread) is resolved
  by reading `original.receipt`, with one original and one native turn;
- a wrong binding (web and Holodeck), another pair, a revoked device grant and
  finally a revoked owner are refused with nothing written;
- the web original is recorded once in the integrator stream at ingest and read
  through `stream.events`;
- TeleDaimon's owner-socket frame is v1 `original.submit` (never a legacy
  Admit) and `telegram:<update_id>` is admitted once; a redelivered update is a
  `duplicate` at the same cursor with no new turn; a bot-authored Telegram echo
  of a reply enters no native turn and no original.

`tests/gateway_client_conformance_topic_io.py` reads one owned Claude topic
through `topic.history` over HTTP, `LocalClient.topic_history` and the
selected-session view on a synthetic Gateway journal. A human original answered
by a resident console turn appears with its reply, a reply the console
published outside a turn is in `console_replies`, and an unsent original that
Gateway later carried into a turn as late context is no longer pending, while
an original that is still unsent is. A second journal with two turn pairs,
console replies published between them (one written before publications had
a creation time), an original whose failed turn left delivery unconfirmed and
was answered in the console, and a queued original is rendered by the actual
Sessions workspace module: it reads in time order with only the queued
original last, and a page with earlier history omits the older replies.

Not covered yet: the topic event stream items, reconnect and restart
ID stability, expired cursors, stale writes and a slow subscriber (see
[Next slices](#next-slices)).

## Authentication per client

Each client keeps its own credential; the API adds no shared secret.

- Web Conversation and the Conversation frame hosted in Holodeck use the
  same-origin dashboard session or the shared Home browser session, with the
  CSRF header on writes.
- TeleDaimon and other device clients use an operator-enrolled `Companion`
  device grant. Its scope and its workspace, file and decision flags select
  the operations the descriptor lists.
- A topic's being uses a `HomePublisher` grant (below). It reaches only the
  three `home.*` routes of its own topic. A client credential never reaches
  them, and a publisher credential reaches nothing else.

Resolve actor and permissions server-side per request. Keep tokens out of URLs,
event data and logs.

## Topic history, events and originals

Use the workspace session identifier and the browser's current grant. Send the
history page's opaque `earlier` on older-page reads. A stream starts from the
latest page's `resume` and reconnects with its last event ID. Discard a stale
cursor on HTTP 409 or an SSE `resync` event. IDs and message rows come from the
native projection.

A page holds turn `items` (each original at its turn's start, each answer at
its completion), `console_replies` that a persistent Claude console published
outside a turn, `unconfirmed_items` and `pending_items`. A console reply's
`timestamp` is when Gateway created the publication; a reply written before
Gateway recorded that time carries the latest known time not after it (its
anchor turn, the previous publication of the topic with a known time, the
latest Telegram original of the chat with a smaller message ID) and
`timestamp_estimated: true`. An unconfirmed item is a human original whose
delivery stayed uncertain while its turn ended; it keeps its capture time and
phase and waits for nothing. Only originals that still wait (queued, sending,
steering, unsent, waiting for a subscription reset, or in a running turn) are
pending. Clients show every item that has a time in time order, a human
original before an answer recorded at the same time, and the pending ones
last. When the page has earlier history, console replies and unconfirmed items
older than its first item are left out, so later reads stay in order.

The originals routes use the existing paired Conversation entry writer and
receipt. The writer still requires its entry binding revision, client-allocated
original ID and CSRF header. An identical retry returns the existing receipt; an
interrupted HTTP response is resolved by reading the receipt. Admission, native
acceptance, completion and projection delivery stay distinct. The topic reads
do not add a direct topic writer or a transport grant.

## What is wrong

`alert.list` gives `daimon.gateway-alerts/v1`: what is wrong now that concerns the
person, each one while it is open. The rule is the one of the Telegram notices
([alerts](alerts.md#what-the-human-reads)), in the same function: what needs the person, what is
critical, and a broken channel of the daimon's, after its grace; it is selected once for each look of the receiver. What the daimon handles
by itself is not in it, and neither is how much of that there is. Each one has the words of the
lexicon in the language asked (`language`, else the receiver's) and no identifier, code or text
of a producer. `state` is `unknown` while the last look is old or failed: nothing is then said to be wrong,
nor to be well. `valid_for` is for how many seconds from the answer it holds without another one: a client that has
no newer one by then says that it cannot be known since `observed_at`, and reads again before it. Its permission is the one of the web's alerts (`alerts_access`); a Gateway without Alerts answers 404.
`changes` names `alerts` to a device only when this changed, and not each time that the receiver looks.

## Integrator stream

The integrating conversation integrates everything. Gateway records every
original, reply and status that reaches any topic of the paired human, by any
path (Telegram topic message, web, Holodeck, voice, topic-native turn, goal
round, console reply, session request or result), in one per-human stream at
the moment it is stored. Per-topic stores keep working unchanged; they are the
sources the stream is derived from. The web Sessions topic view reads the
stream (see [Topic view](#topic-view-a-filter-over-the-stream)); the other
readers are not switched yet.

- **One writer.** The `integrator_stream` table is written only by SQLite
  triggers on the source tables (`src/store/integrator_stream.rs`). No Rust
  code path of the Gateway inserts into it, so no ingress or reply path can
  bypass it, and each event commits in the same transaction as the row that
  caused it. A conversation the new core serves has no rows in those source
  tables: its entry, with `app_stream` set, writes its own originals,
  replies and statuses into the same table under the sources
  `core_originals`, `core_deliveries` and `core_turns`, keyed by the paired
  human and the conversation (`HUMAN/CHAT:THREAD/LOCAL`) so that a row is
  written once and two cores' local ids never meet (#1827,
  `crates/daimon-entry/src/stream.rs`). It writes only what the human saw in
  the topic, under the session the human created and may still use: never
  an internal request, a return to a conversation or a part for another
  human. Its web originals and answers stay the Gateway's rows. What a peer
  wrote over Matrix is written with role `peer` and its `author`, never as
  the human's: each mail, and each answer to a request, that a batch of the
  heartbeat brings, once, under the message's own id
  (`HUMAN/CHAT:THREAD/matrix:MESSAGE`, with no
  status, since nothing waits for it there). `doc.message_id` is the id under
  which the presentation has the same message (`matrix-inbox:MESSAGE` or
  `matrix:MESSAGE`): a client that reads both shows it once.
  The door of the apps (`daimon-reception`) gives role `human` only where the
  document of the row is of the paired person: where it is of another, or there
  is none, the role is `peer` and `author` says whose it is or `author unknown`.
  What was brought of before, once, from the old Gateway has `recorded`, always, whatever its
  `kind`: it says that the event is of that record, and nobody is said to have written it. Its
  `role` is always `peer` and its `author` always `author unknown`, and `recorded` has what the
  old record said, as data and never as the author: `{"role": "human" | "peer" | "authored",
  "name": "..."}`, each only where the record had it, so `{}` where it said nothing (no `reply` and no
  `status` of it says anything). `authored` is what came from a session or a part of the Gateway.
  The `kind` and the links beside it are those that it had. A client that does not know the field shows an
  author that is not known; one that does can say "by the earlier record: the person", and never
  shows such a `reply` as the daimon's by its `kind` alone. An event without `recorded` is as an entry
  wrote it.
  Who wrote over Matrix has `name` too, when the owner's labels registry names
  that being.
  What a microphone heard that calls the daimon is an `original` of
  `core_originals` too, with its statuses by `input_id`, in the conversation and
  never among the coordination notices. Nobody wrote it: a client shows it as a
  message that comes in, with its origin, and never as the person's own. Its
  `text` is what was said, and its `doc` has:
  `role: "peer"`, `channel: "heard"`, `client: {"surface": "heard"}`,
  `voice: true`, `input_id`, and `heard`, with `place`, `microphone`, `at` (when
  it was said, in milliseconds; the event's own `at` is when it was received)
  and, only if the module that listens says so, `seems` (a name) and `sure` (0
  to 1). `seems` is a guess that nothing authenticated: show it as "seems", with
  `sure` if it is there. In the conversation that receives what comes for the
  being, `heard` also has `cap`, with `hour` and `day` (how many may be heard
  there) and `past`: with `past: true` it came past that, and is kept with no
  answer yet; its statuses say when it has one. `author` and `name` are not there. Its answer is a
  `reply` like any other, and shown like any other.
  What was heard of a `reply` that was read aloud comes later, as a `status` of
  `core_deliveries` with that reply's `doc.delivery` in `delivery`, and in `aloud`
  its `outcome` (`spoken`, `not_spoken` or `cut`) and `at`. A `cut` has the `text`
  that was heard, with `approximate: true`: it is estimated by time, and shown as
  such. A reply that no such `status` names is not known to have been heard.
  What a turn says while it runs is a `reply` with `kind: "progress"`. The answer
  of the turn is its last text, which may be in pieces, and it is said in one of
  two ways. Where that text is the same delivery that was said on the way, its
  `reply` is not written again: a `status` of `core_deliveries` comes with its
  `doc.delivery` in `answer`, once, which may be after the end of the turn. It is
  the answer from there on, as one with `kind: "answer"` that came at that moment.
  Where the answer has a message of its own, it is a `reply` with
  `kind: "answer"`, also if the same words are there as said on the way: then
  they are shown twice, and only that one is the answer. A `progress` reply
  that no `status` names is, so far, only what was said on the way; nothing
  follows from it about the turn. One limit: where an answer is given at two
  places of the conversation (to a message of the app that was read late, and
  to one of Telegram), which of its deliveries is the answer is not said. It is
  not named, unless it was told before the second place had it, and the `reply`
  of each place comes or not as in an earlier release: a client can have it
  twice, or only as said on the way. An earlier release wrote neither for an
  answer whose words were there, and those of before the first start of this
  one stay so.
  What it says in a turn that serves nothing of the person has `asked_by`, with
  whose it is in `kind`: `topic` (another conversation, with `conversation` and
  `name`), `being` (another being, or somebody of the tribe, with `author` and
  `name` when they are known) or `heartbeat` (its own rounds and alerts). One
  more is `heard`: every original of the turn was heard by a microphone, and the
  answer is read aloud there. It is of this conversation, and a client shows it
  as any answer; it only does not read it aloud again by itself. Each text has
  it, also those of `progress`; where the person wrote into the turn too, what
  comes from then on has none, and neither has what a request of such a turn
  brings back later, since nobody reads that there. The
  result of a request that it made has whom that request was made for, also its
  own rounds. An answer that the app's general shows for a home with no Telegram
  has it too, from the Gateway's sources. A client
  can show these apart, and they are not read aloud by themselves. One without
  it is of the person, of their goal, or whose it was is not known. A notice
  never has it: what waits for the person comes as one.
  What the being itself says over Matrix, to the tribe, to another being or to
  its other bodies, is a `reply` of `core_deliveries` with `kind: "notice"` and
  `sent: "matrix"`, under the send that it echoes: a client shows it as Matrix,
  never as an answer, with its text exactly as it is, which says to whom it went.
  Limit (owner: #1787): an answer that the conversation reads with its own
  tools (`matrix_status`, `matrix_reported`) never reaches the new core as an
  original, so it has no row; the presentation has it, with its author. While
  this limit is written no client may declare itself a reader of the stream
  alone. What closes it: the Gateway hands that fact to the core by the way of
  the batches, and the entry stays the only writer of these rows; it never
  reads the Gateway's store for them. A
  Tribu request (`author` `tribe-member`) is written with its statuses.
- **The order of the being.** What an entry writes here goes also to `being-stream.sqlite3`, beside this store
  (`crates/daimon-stream`): one index of all the conversations of the being, with the same `seq` and, in place of the
  words, which document of which core has them. This table gives the numbers and is written first; a thread of
  the entry that only follows it gives the index what it lacks, by itself and without holding the stream. So a row may
  come there after a later one: until the index gives the numbers, nobody follows it by `seq`. Nobody reads it yet. What only this table has
  is a hole there until the mover brings it. It is what the contract is served from once it leaves this store; the
  two are written together until nothing reads this one (owner: #1787).
- **Events.** Each row has `seq` (capture order), `human_id`, `session_id`
  (the topic, or the integrating entry session for a Conversation original),
  `kind` (`original`, `reply` or `status`), `source` and `source_key` (the
  source table and row; a status key includes its phase, one row per
  transition), `at` (UTC, trigger time), `text` (all its words) and `doc` (links: channel, role `human`,
  `authored` or `peer`, `input_id`, `instruction`, `local_turn`, native
  item, publication kind). An original is followed to its reply through
  `input_id` → instruction → `local_turn`.
- **Sources.** Originals: `interaction_sources` (every channel),
  `conversation_inputs`, `general_deliveries`. Replies: native final items,
  `interaction_results` (finals and live corrections), a completed turn's text
  when no native item carries it, topic publications (console replies,
  notices, handoff results, artifacts) and, for an original without a
  Telegram message to answer (web, Holodeck, voice), the notice about that
  original (its `canonical_routing_notice` audit row marked `visible`,
  recorded in the conversation it came from; other operational audit rows stay
  out, and earlier notices are not backfilled). Statuses: instructions, turns,
  Conversation input phases (a voice transcript arrives with its phase),
  Telegram voice inputs, session requests, deliveries, goal controls, Gateway
  goals and rounds, goal retries, native questions, Matrix requests and
  clarifications. Native commentary progress and derived topic projections
  (native items, entry progress, input echoes, portable exchange copies) stay
  per topic.
- **Bypass test.** `STREAM_SOURCES` registers each source table with its
  triggers and `STREAM_EXCLUSIONS` justifies every other table that has a human
  column and a text or status column. Tests fail when a registered trigger is
  missing, when anything else writes the stream, or when a new table holding a
  human's content is neither registered nor excluded; behavioural tests drive
  each ingress and reply path through the store and check order and links.
- **Backfill.** When the stream (or a newly registered source) is first created
  at startup, existing rows are inserted in historical order with their best
  recorded time, once (`integrator_stream_backfills`). Earlier status
  transitions were never retained by the source tables, so each status source
  contributes its current status. On the reference journal (about 48,000
  events) the backfill takes under a second.

`stream.events` (`GET /api/gateway/v1/stream?after=SEQ`, `LocalClient.stream`)
returns `daimon.gateway-stream/v1` (`streamPage` in the schema): at most 256 of
the paired owner's events after `SEQ`, oldest first, with `after` to resume
and `more`. Additively, `?before=SEQ` (`LocalClient.stream(before=SEQ)`,
`GatewayClientV1.streamBefore`) returns the latest 256 events with a smaller
sequence (`before=0`: the newest events), still oldest first, with `before`
(the page's first sequence) and `earlier` (older events exist); `after` and
`more` keep their meaning, so a client follows from that page's `after`.
`before` and a non-zero `after` together are refused. With `before`,
`topic=ID` (one of the owner's topics; also additive) keeps only the events of
that topic: `before` and `earlier` are then its own, and the page names it in
`topic`, so a client can tell it from a server that ignores the filter.
`instructions` tells where
the instructions a page names stand now, as `{ID: {status, local_turn}}`:
the events are the history and record each phase once, so their last phase may
be past. `status` is one word of a closed list (`instructionStatus` in the
schema), decided once by the provider, and a reader combines nothing: `taken`
(the new core took the original; it was sent, although this engine settles it
as `cancelled`), then `carried` (it was never sent itself and a later packet
that was taken in carried it, `Store::late_context_status`; it does not say
that it was answered), then `received` (its session has it and works on it),
then the phase of the instruction. A word the reader does not know is shown as
not known. `local_turn` is the turn it is bound to now, or null. The receipt,
list, trace and Telegram reads of the web adapter carry the same
`instructions`; the phase of a route is read only for an instruction that no
read has named (`GatewayClientV1.status`).
A Telegram message without a route says only what its own row proves: that its
delivery is not confirmed, or that it is held. `journaled` proves that Gateway
kept it for the engine that owns the conversation, not that a session has it,
so the page shows no state for it.
`?instructions=ID,ID` (at most
128) returns only that, for instructions already read. `topic` is the owner's
topic identity when the event's session is one of the owner's bindings. It has
the permission of `original.list` and reads the journal read-only. The owner
socket also serves `input stream SEQ` (forward only).

**Whole texts and files.** `text` has all the words of the event, however long
they are: a client shortens on its screen what it does not want to show at once.
An event of 4000 characters or more says how many it has in `doc.chars`. The page
does not cut them, so no event of this release says `doc.cut`; one of an earlier
release said with it that `text` was only the first 4000. What an earlier release
kept cut is completed once, when the Gateway starts, from the row that the event is
of. If that row has other words now, `doc.only_start: true` says that the start is
all there is, and `text` ends in `…`. What the new core wrote is completed by its
entry when it starts; until then it says `doc.cut`. `event.text` returns the same words
(`eventText`: `{schema, seq, text}`), for clients that ask for them. `doc.files` names what came with a message or an answer,
`[{name, media_type, bytes, sha256}]`, and `file.read` gives the bytes of one of
them, as `application/octet-stream`. Both read an event of the paired owner only
(404 otherwise); `event.text` has the permission of `stream.events`, and
`file.read` needs also the permission of the daimon's files (`artifact_access` of
a device). The original of an app or the web names what was uploaded with it in the same
way, in both its events (`conversation_inputs`, and `interaction_sources` in the
topic it goes to), and what was said by voice also in the status that brings its
words, so that a client that shows them where they came opens the file there; one from before this release does not. The bytes are kept beside the store of the engine flag for 30 days
and up to 5 GB for each host, the oldest going first, never one that a delivery
still owes nor one staged in the last hour (the 5 GB are what each hourly sweep
goes back to, not a ceiling at every moment), and one that a row of the being's index names for as long as that row; a file over 50 MB is only named. 410 says that they are not kept, and
503 to ask again: the event still has the name and the size. An event that an
earlier release wrote has no `files`. `event.text` says 410 of one that has only
its start. `by_hand` (`settled`, `dismissed`) in a status says that a person
decided how a delivery whose acknowledgement was lost ended.

### Topic view: a filter over the stream

The topic-selected view of the web Conversation is a client-side filter over
the integrating conversation's stream; selecting a topic draws at once what is in
memory, and reads only what is missing of what is seen.

- **What is seen, then incrementally.** `dashboard/web/integrator-stream.js`
  (`window.IntegratorStream`) reads the newest page with `before=0` when the
  Sessions workspace first loads, never the whole history. Of one topic it then
  reads back, with `topic=`, until the 60 messages drawn are there: the
  integrating conversation, whose timeline looks through its last 240, when the
  page opens, and another when it is first opened (at most 8 pages, more only
  while nothing of it can be shown). Earlier pages of a topic are read when the
  reader scrolls past what is in memory. It follows with `after=` as
  soon as a notice of `api/interaction/events` names the `stream` channel (the
  stream has a newer event; the store's other writes do not name it), on the
  Conversation's existing refresh, and after a submission to the selected topic:
  one read at a time, and one more if a notice came meanwhile.
  A topic's read that failed is asked again with the page's own retry. No timer,
  poller or service is added. Events are kept in memory, indexed by
  `topic` (the workspace session identity).
- **The topic view.** Selecting a topic renders synchronously from that index:
  human and peer originals and replies in capture order (`seq`), a turn's reply
  after the originals of that turn (a steer recorded after the reply still
  precedes it), statuses not as bubbles but as the original's existing
  delivery label (where its instruction stands, taken only from
  `instructions` and read again every 30 seconds, while the page is seen, for
  those that still wait, are uncertain or that the new core has; its turn comes
  from there too; a turn's status decides whether an accepted original still
  waits), and only originals that still wait last. An original whose ended
  turn left delivery uncertain keeps its place and label; an unsent original
  that a later packet carried shows as received and waits for nothing; one that
  was not carried stays held, and keeps its place once later replies follow it.
  Nothing that comes later in the topic changes the status of an original with
  an instruction.
  Authored originals (goal rounds, session returns), other topics and the
  integrating conversation's own items are hidden. A trailing Coverage
  declaration is metadata, as in the per-topic reader. At most 60 messages
  are put in the DOM on selection; scrolling shows earlier ones from memory
  (at most 240 in the DOM).
- **Exact events on demand.** Listen, Continue reading (of an event that an
  earlier release kept cut) and the reply to the latest request question resolve the
  message in the per-topic history (`interaction/sessions/{id}`) only when
  pressed, and then use its existing part reads and Listen source. That
  history does not have what the new core wrote, so its own event is read: a
  message that is cut says so, and Continue reading, Copy and Listen use
  `event.text`; Listen names it `stream:SEQ`, with the SHA-256 of the whole
  visible text as its revision, under the session-workspace grant. If the rest
  is not there yet (410), the page says that too. The integrating
  conversation's timeline does the same.
- **Files.** The `doc.files` of a message are listed below it and opened with
  `file.read`, checked against their digest before they are saved or shown. A
  message with files and no text is a message. `can_open_stream_files` in the
  presentation says whether this credential may open them; without it, and
  above 50 MB, they are only named.
- **What opens.** A topic opens when it has a destination or when the stream has
  a message of it that the page shows, also one born in the new core, which has no
  per-topic history; without a destination it is read only. Its last activity,
  for the order and the 24 hours of the list, is the later of the observed
  conversation and the latest message the page shows, by its own time.
  It is an estimate: the provider takes the latest time among the last 20 shown
  messages of each session, and some that the page folds or drops when it draws
  them (a duplicate report, joined requests, a reply with only its Coverage line
  or only tabs and line breaks) can count.
- **The integrating conversation.** It keeps its own timeline, with the replies,
  requests and inputs that Gateway presents. What the new core writes there in
  Telegram, on both sides, is only in the stream: the timeline draws the last 60
  of those messages (`core_*` rows of that topic), and looks through the last
  240 for how far a person's message went. It says that older ones
  are not shown. The core does not write there its answers to what was asked in
  the web app, which arrive as replies; one that arrives both ways
  (`newcore:<conversation>:<delivery>`) is shown once, as the reply. A person's message with a card of its own only takes
  how far it went; it reads as answered by its own publication receipt, never by
  a later reply. Two sources in one timeline are a bridge, and no third one
  joins it: once the stream carries questions, requests, files, Matrix and voice
  (Rewrite), the integrating conversation opens from it as any other topic and
  its own timeline goes away (DaimonApp).
- **Compatibility.** The Raw view, and every topic view when `stream.events` is
  unavailable (an older Gateway or dashboard, a refused or invalid page),
  keep the per-topic history reads. The composer's "To <topic>" destination
  is unchanged.

`tests/session_workspace_stream_ui.js` renders the actual workspace module on
a synthetic stream (order, follow, preview settlement, Listen and Continue
reading resolution, history fallback) and measures the topic switch with about
50,000 events, 5,000 in the selected topic (under 100 ms; no read on
selection). `tests/integrator_stream_topic_io.py BINARY` lets the release
binary create the journal and its triggers, writes a Claude topic's rows to the
real source tables, and checks that every original and reply the per-topic
reader shows is in `stream.events` filtered by that topic and vice versa, and
that the workspace renders both in the same order.
`tests/session_workspace_stream_browser.js` is the local Chromium
qualification of the same switch at 390x844 (not run in CI, like the other
Chromium checks).

## Scoped Home publisher

A topic's being publishes to its Home through Gateway. Home's DAC is the one
access decision; the publisher only selects the actor and destination.

1. The paired human (owner) enrolls a grant for one current topic:
   `python -m dashboard.home_publisher --config CONFIG enroll TOPIC OUTPUT`.
   `enroll-all CHAT DIR` gives one with no end to every topic of that chat that has none
   that works, at `DIR/THREAD.json`: run before the opener looks, it makes every topic be born with it.
   Enrollment refuses a topic that is not the paired human's current binding.
   The credential file names the topic and a `HomePublisher` authorization.
   It has no end: it stands until `revoke GRANT_ID` removes it (`--seconds`
   gives one an end of its own).
2. The worker registers `adapters/home/home_publisher_mcp.py --base URL
   --credential FILE` through its harness's MCP configuration. Its tools
   (`read`, `publish`, `set-visibility`) have the same names and inputs as
   daimon-home's own publisher, so a harness registers either the same way.
3. On each call the receiving boundary checks the grant, that the path topic
   is the granted topic, that the topic is still the paired human's binding at
   the same native generation, and that the paired human is still authorized.
   It then reads the being's private `dm.home-dac-publisher/v1` binding
   (loopback Home DAC base, home, daimon actor, plus either `token` or an
   absolute private `credential_file` containing `{actor,token}`) and requires Home's
   `/access/self` readback to name that daimon actor in that Home. It checks the
   grant and topic again immediately before forwarding one Home DAC action with
   the worker's expected revision and idempotency key. When supported by the
   Home publish schema, Gateway adds the bound decimal `<chat_id>-<thread_id>`
   to the edition. It omits provenance for non-topics and legacy schemas.
   The caller cannot set or override the field.
4. Home decides readers and validates the publication. `hiddenOn` (`web`,
   `holodeck`) is the owner's per-surface filter from daimon-home #17: Home web
   projects the `publications` surface and the Holodeck house the
   `house-publications` surface. A filter only hides what Home already allows.

A wrong topic, an expired or revoked grant, a changed topic generation, a
binding for another actor or role, an unknown surface or a Home refusal returns
a typed refusal and writes nothing. The Home bearer stays in the receiving
process; it is never in worker arguments, environment, MCP responses or the API
responses. The per-topic grant is visible to the worker that holds it. A
same-UID private file does not isolate it from a native tool that can read host
files; its reach is one topic's Home actions until it is revoked.

## Harness registration

The owner opts in per topic. One owner-private grants directory serves one
being's Gateway; `<grants>/<topicId>.json` is the credential that `enroll`
wrote for that Telegram topic. A missing, expired, broadly readable or
malformed file registers nothing, and the turn is otherwise unchanged. The
worker passes only the credential path; the publisher reads the grant per call.
The registered server is `home_publisher` with the tools `read`, `publish`
and `set-visibility`, launched as
`/usr/bin/env -i PATH=/usr/bin:/bin HOME=<home> <command> --base <base> --credential <file>`.

- **Claude** (`adapters/claude/gateway-worker.mjs`): owner profile field
  `homePublisher: { "command": [...], "base": "...", "grants": "/abs/dir" }`.
  Only paired host-access turns with a selected topic register it. The
  registration is outside the native session scope, so adding, revoking or
  removing it resumes the same session; a field added to that scope once
  broke resumption of existing sessions. The worker checks the `home_publisher` catalog
  before exposure and requires the same grant bytes before releasing input or
  accepting steering; a grant removed in between sends nothing.
- **Codex** (`src/home_publisher.rs`): Gateway profile
  `[codex.home_publisher]` with `chat_id` (the forum chat whose topics may
  hold grants), `command`, `base` and `grants`. A granted topic's
  `thread/start` and `thread/resume` carry `mcp_servers.home_publisher.*`
  config overrides; no grant leaves the request byte-identical. Bounded Tribe
  and idle heartbeat turns never register it. A thread already loaded by the
  shared App Server keeps its MCP set until it is next loaded. Codex CLI
  0.167.0 was observed to connect the per-thread server and run its tools
  through `mcpServer/tool/call`.
- **Antigravity** cannot register it yet. Its start frame carries no topic,
  and the worker admits only fixed no-argument observation callbacks behind
  an exact provider catalog gate, each callable once. Registering the
  publisher needs a topic in the Gateway's Antigravity start frame and an
  argument-carrying callback in that gate.
- **Muse** cannot register it yet. Muse Code 1.4.25 refuses
  `session/start.config.admitSessionMcpServers` with
  `session_mcp_admission_unserved`, and a host-wide MCP entry would reach
  every topic rather than the granted one.

Qualification per adapter covers no grant (no tool, same scope), the granted
topic's real registration, a resumed session, another topic on the same host,
a stale or readable grant and a revoked grant. The receiving journey runs the
registered tool against daimon-home: identical retry returns the same result
with one publication authored by the being's daimon actor; a credential naming
another topic of the same host, a changed topic generation, a binding for the
human actor and a revoked grant are refused with nothing written; neither the
Home bearer nor the publisher token appears in the registration or results.

## Next slices

- Register the publisher for Antigravity and Muse when their topic paths can
  carry a per-topic MCP server (above).
- Qualify the Claude console and Code Mode workers. Console topic profiles are
  already per topic and accept owner `mcpServers`; this slice covers only the
  SDK worker.
- Move Holodeck's topic-room reads to `topic.history` and `topic.events`.
  Voice, upload preparation and administrative controls stay on their existing
  routes for now.
- `original.receipt` (input status) accepts only UUID originals, so a Telegram
  original `telegram:<update_id>` is readable through `original.trace` but not
  through `original.receipt`. Serve its receipt under the same ID.
- Extend [Conformance](#conformance) to the same ordered native items in
  history and stream, stable IDs across reconnect and restart, expired cursors,
  stale writes and a slow subscriber.
- Release through the supported route with rollback and an effect receipt, and
  verify the served publisher with an authenticated readback.
