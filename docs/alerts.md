# Daimon Alerts receiving adapter

Telecodex consumes `daimon-alerts/v1` from
[AlterMundi/daimon-alerts](https://github.com/AlterMundi/daimon-alerts), pinned for
qualification to `73d8008638c767bff777ac20ed4145a006c85a65` (contract revision 1.1). The
vendored schema is `alerts/contract.json`, SHA256
`d2554157fd61715375dbf342dc723e310549183de8f9d18d5c803ec90f7b9be9`.
Schema origin is that repository's MIT-licensed consumer contract. Keep the pin,
schema and integration fixtures coherent when extending the protocol.

Who watches them is a program of its own, `alerts/`, one process for each being: no
web, no native turn and no conversation has to be open for it. It neither consumes
Telegram updates nor touches native goals, Stop, processing cursors, provider
selection or recovery. Daimon Alerts owns producer observation; this observes its
availability and tells each one what is theirs.

It reads the service and its own settings, no store of conversations, and leaves what
it found in `state_dir/alerts/`, private to the being, each file with when it was looked
at, until when it holds and whose it is. **Old means unknown for every reader**, so one that
died is seen by what it stopped writing:

| File | Who reads it | It holds |
| --- | --- | --- |
| `person-RECEIVING.json` | the door of the apps (`alert.list`) and the old web: what concerns the person, in the words of each language | two looks, at least 30 s; not at all after a look that failed |
| `daimon-report-SELECTION.json` | the heartbeat of the daimon | two looks, at least 300 s |
| `view.json` | `--state`, and the technical record of the old web | two looks, at least 30 s |

`RECEIVING` names whose they are without saying it: another scope, person, service or
credential has another. It is in each file too. The web and the door of the apps look for
their own, so what another receiver wrote is not known to them. `SELECTION` is of that and
of the `daimon_scopes`: the heartbeat is told this file, and takes a report of the alerts, of any
version, only if the name of the file is the one that it says inside and it says until when
it holds. Anything else is that the alerts are not known. As it starts, who watches takes away
the files of others, which nobody believes.

So in a home this watches first, and then the heartbeat is told the file (`daimon_file` of
`--state`) and gets a release that asks for it; until both are so the daimon is told that
its alerts are not known, which is so. The same when a scope is added or taken away.
`--state` says the name of the file for the person (`person_file`), which the door takes in
its settings; it changes when any of those does.

None is written longer than its readers take: 1 MiB for the person, and of the daimon's
report as many incidents as fit in what the heartbeat selects (64 KiB), `truncated` if not all.
A view that is too long leaves the record of each delivery out.

The page of the old web is told that there was another look when `view.json` is replaced; a
device, only when what concerns the person changed.

A Questbook card is a task of its person and has no clock: how the cards are is in `view.json`.

## Its unit, and the order in which it takes the place of the web

`alerts/daimon-alerts-receiver.service` starts it from `RELEASES/current` of the core,
whose package carries it (`scripts/topic/release-files.txt`). It needs Python alone. When
another release is set as `current` it ends by itself and its unit starts that one.
Of the two it runs what is `enabled`: a home with `[traffic]` and no `[alerts]` has the meter of its bot alone.
Its settings are the `[alerts]` and `[traffic]` sections described below, with the same
`state_dir`, `receiver_config`, `bot_id`, `bot_username` and `telegram_split_binding` that
the web had, in `~/.config/daimon-alerts/receiver.toml`: the journal of deliveries stays
where it is and its binding is the same, so nothing is told twice. `launcher_origins` is of the web.

In each home, in this order, by its release:

1. The sign in the button of Telegram ends with the web: with the web as it was or with this
   one, `python -B -m dashboard.operator --config FILE publish-menu` leaves the button plain, and
   `inspect-menu` shows it. `restore-menu` puts back the one that was there.
2. Who reads goes before who writes. The heartbeat that refuses a report past its time
   (`valid_until`) is in use before, or at the same change in which, it is given `daimon_file`: an
   earlier one takes an old file for what is so now. The old path may say meanwhile that it is not
   available.
3. In one change, the web that has no receiver goes in and this unit starts, with the same
   journal and the same credentials, and the receiver of the web is retired there: no program that
   has one is left that could be started in that home. Never two at a time. Where the
   meter of the bot names who sends (`[sources]` in docs/bot-traffic.md), it names this unit.
4. The door is given `person_file`, and the heartbeat `daimon_file`, once this unit wrote them.
5. `python3 -I RELEASE/alerts --config FILE --state` says `available`, and one real notice was
   seen delivered or withheld. Only then is the web turned off there.

**There is no way back to the web.** The state of a notice is in the journal, and only the unit that
runs ends one. The receiver of the web cannot read what this one wrote there: it would tell again what
was told, or tell what somebody had settled. So once a home has changed it goes forward, or to an
earlier release of this same service, and the page of the web without a receiver. While that is
repaired the notices wait, and the bot says so.
For that reason Ítaca changes first, and no other home does until a real alert was told there in the
conversation.

## Who tells the person, and who says that alerts do not arrive

Who decides is this; who talks to the person is the core. `alerts/sender.py` gives each
notice to the entry of the conversation with `daimon-engine-flag STORE notice`, which says
it there as any notice of its own, for every client, and begins no turn. How it went is read
at each look, also after a restart.

**A notice never changes its way.** It goes by the core, or it waits for it. What the bot
says is another thing, and the only one that it says:

- **That alerts are not arriving.** An alert may be that this entry is down, and then it cannot
  say so. When a notice has waited for 120 seconds (`WAIT`, the one place), also one that the entry took
  and did not tell, the bot says that alerts do not reach the conversation, how many wait and where
  they are seen (`outage` in the lexicon). It says it again only if since then the core told a
  notice, or a day passed. Its limit: during an outage Telegram says that alerts wait, not what each
  one is. The apps show them.
- **Once.** The attempt is written and then it is sent. What may have arrived is not sent again, and
  only what Telegram says that it put in this Topic, with its number, is `told`. Telegram that asks
  to wait is asked once more after that time. The limit that the entries share is waited for, and is no
  try; where the store cannot be asked, that one message goes without it. Where nobody answers for the
  bot, it is asked three times more, after one, two and four minutes. Anything else is final.
- **Nothing depends on it.** The credential of `[alerts.core.last_resort]` is read as it is used, and
  only the bot of `bot_id` is asked. Without it, or with another one, the alerts go on by the core,
  and `outage.ready` of `view.json` is false. `telegram.bot_token_file` of `receiver_config` is another
  thing, also where it is the same file: with no split it is part of what the journal of deliveries is
  bound to, so without it, or with another one in its place, nothing is given until it is back. A being with no bot has no `[alerts.core.last_resort]`: its notices wait.
- The sending itself is `scripts/topic/bot_message.py`, the one piece of this host for a
  message by the bot without an entry.

**While a release is installed that does not know what a notice is**, or one serves a conversation of
the home, the store takes none: it would begin a turn with it. Those notices wait as with an entry that
is down (`deliveries_held`), and the bot says that they do. So every release from before the 29th is
retired (`daimon-release retire`) before this is turned on.

Of each notice:

- **Its words are of the moment in which it is offered.** The store is asked first where it is. Only where
  it is not there is it offered: its incident is read then, and then its words are made. That nothing was
  lost is said only if it is known then. If its incident ended with nothing lost before anybody
  took it, it is taken back and withheld (`already_resolved`). If work may be lost by now and it
  said that it was not, it is taken back and given again with other words, under its name and
  `-loss`. Its limit: what the entry took already stays as it was said, and only a later notice of
  that incident says more.
- **It goes where it was first given, and nowhere else.** Each flag store has an identity of its own,
  random and made with it (`daimon-engine-flag STORE identity`). It is kept with the notice before the
  first offer, and each command names it (`of IDENTITY`): the store compares it in the same transaction
  in which it does what is asked. With another store in that place, also in the same file, the notice is
  held: it goes on if its store comes back, in that place or in another that the settings name. None
  is made by asking. Its limit: a copy of a store is the same one, as it was when it was copied.
- **For a day.** After that nothing more is given or taken back, and what is known of it is its end.
- **What fails of one is of that one.** It is counted in `deliveries_held`, and the others, the report
  for the heartbeat and the new alerts go on. Only the journal of the receiver or its own authority
  ends a look.
- **They take turns.** How those of before went is looked at for ten seconds in each look, one at
  least, the longest not looked at first, and each end is kept as it is known.

**Which conversation is the general one** is what the `[interaction]` of `receiver_config` names
(`chat_id`, `topic_id`), and it has to be of the person alone. It is no setting of the alerts. What microphones
hear may go to another one (`receives` of the flag store), and that says nothing of this. When the
settings of the old Gateway go away, this moves with those of the door of the apps
(`docs/runbooks/door-of-the-apps.md`), which reads the same file.

`local_deliveries` of `view.json` has one answer for every reader, `told`: `core`, `bot` (those of
before the core told them), `not_told` or `not_known`. `outage` has when the bot last said that they do
not arrive (`at`) and what came of it (`told`, `not_told`, `not_known` or `not_yet`).

```toml
[alerts.core]
flag_store = "/home/USER/.local/state/daimon-engine-flag/FLAG.sqlite"

[alerts.core.last_resort]      # only with Telegram
token_file = "/home/USER/.config/BEING/bot.token"
api_base = "http://127.0.0.1:PORT"   # the meter of the bot
```

Nothing of the old Gateway is asked: its control socket is not used here, and where
`telegram_split_binding` is set it only says that the journal of deliveries is the same one.

`alerts/meter.py` reads the journal of `scripts/bot_traffic.py`, by which all that goes out
by the bot goes. It limits no sender. What it holds is written at each look, so a restart
loses nothing of it.

It ends between one act and the next, never in the middle of a write or of a sending, when
it is asked to or when another release is `current`. Nothing of the entries finds that for
it: they are started again by who sets the release. `--state` says the `release` that
runs and the `current` one.

## Configure and qualify

Add the commented `[alerts]` section from `dashboard/config.example.toml` to the
owner's private configuration. Enable it explicitly; provide loopback
`base_url`, an owner-only regular `token_file`, the exact `receiving_scope` and
`adapter_id`. The service credential requires `status`, `read`, `acknowledge`,
and, for delivery, `deliver` and the matching adapter association. These IDs are
bindings, not identity proofs or new grants.

The existing receiving configuration supplies the control human and the bot token-file
reference. Qualify with `deliver = false` first. How the one that runs is, by what it
wrote, without asking or sending anything:

```text
python3 -I RELEASE/alerts --config FILE --state
```

Set `deliver = true` after grants and `[alerts.core]` are there. A notice goes only to
the general conversation, of the control human. Credential rotation
or receiving-authority changes require requalification; old journal history is
preserved. No token, private error or endpoint enters frontend data or logs.

`interval_seconds` defaults to 15, bounded to 5–300. HTTP requests are bounded,
redirects and environmental proxies are disabled, and responses are checked
against the pinned closed schema. Incidents are paginated up to 200 per view,
with explicit truncation, and filtered again to this receiver's scope. Resolved
history is queried separately so it cannot hide active work; up to 20 resolved
items from a bounded scan are shown with explicit history truncation. Delivery
also checks the exact scope, adapter and captured projection association.

## What the human reads

Notices are for the paired human, not operators. Each one is a short
plain message in the human's language: what is affected, the consequence for
them and whether they need to do anything ("No hace falta que hagas nada; me estoy
ocupando." when the daimon handles it). Producer summaries and actions, incident
and producer IDs, problem codes and recovery instructions never enter it; they
stay in the Sessions Operations disclosure (the diagnostic area) and the daimon
report below. `alerts/notice.py` is generic over the data lexicon
`alerts/lexicon.json`: add a language or subject there without code
changes. `alerts.language` selects it explicitly; otherwise the receiver's
`telegram.human_request_language` applies, then the lexicon default.

The lexicon policy also decides who acts. `payment_required`, `quota_exhausted`,
`authentication_failed` and `access_denied` need the human. Every other code is
the daimon's: the human hears about it only at `critical` severity, with the
no-action wording. A daimon-handled lower-severity incident is never sent to
the human, with one exception: an incident of what the daimon hears of incidents
by. The daimon report travels in the heartbeat's Reports lane, so while that is
stuck nobody hears of what the daimon is said to handle (production 2026-12-22 to
2026-12-26: the lane's own two incidents were withheld as `daimon_handles`). The
incident ids that match `policy.daimon_channel` in the lexicon (the heartbeat's
lanes and the attention probe), or the owner's `alerts.daimon_channel` patterns
(for the general conversation's own failures: `^core-[a-z_]+-CHAT_THREAD-`), are
told to the human once they have lasted ten minutes, saying that the daimon may
not notice and what to ask. While one is told and open, another of them is
kept pending: one stall, one notice. If the told one ends and the other goes on,
the other is told then. First is the one that Telegram already delivered, and with none
the one whose grace ends first. So a receiver that looks late, and finds a warning and a
critical one of the same channel that began together, tells only the critical: until January
2027 it told both or one, by the order of its queue. Where the grace of the warning ended
first, both are told: the critical one is never held.
There is no general rule for "nobody took it": no producer or reader records that
the daimon took an incident, so a time limit alone would send the human every
long incident.

Incidents that resolve within `alerts.human_grace_seconds` (default 180, bounded
0–3600) with their work preserved never reach the human. The current severity decides after the grace, so
an escalation to critical still notifies; an incident already resolved with its work
preserved when the receiver first sees it, or that resolves between the receiver's view
and its send, is not told (`already_resolved`). One resolved with `work_preserved` false
is still told once through its open notice, whose wording carries the unconfirmed work,
even within the grace, so possible work loss is never hidden. The receiver re-reads the
incident just before it records its intent, so a failed re-read only retries on the
next tick. A resolution is never announced:
the incident simply leaves the human's Telegram notices and the Sessions view, and its
resolution reason stays in the service record and the daimon report. A notice not sent for these reasons is *withheld*:
the receiver records the withholding intent before its claim, as for a send,
and then a final non-delivery, so it can never
be sent late or twice. Where the service's `GET /v1/contract` offers `withheld`
(revision 1.1), that is the outcome, with the reason as its `withheld_reason`, so what
was held on purpose is not counted as a failed send. An earlier service answers 404
there and gets `failed` without a message reference, as before. Any other error leaves
the notices that would be withheld in that tick unclaimed until the next one, and shows
as the receiver's error; what the human has to be told is sent all the same. Either way
the local journal keeps the actual reason
(`resolved_within_grace`, `already_resolved`, `daimon_handles`, `resolution_silent`), and
Sessions shows it as `withheld`, not as a failed send. Earlier `failed` receipts are
not rewritten. An incident carries its deliveries, so a consumer with the schema of
before cannot read one that has a `withheld`: every web that reads the same scope takes
this version before the first one writes it, and none goes back.

## Questbook cards for the responsible human

With `[alerts.questbook]` selected, every human-actionable incident (a lexicon
`human_action_codes` code) that is still open after the grace period becomes ONE
card in the Questbook of the human responsible for it, written through the
existing Questbook API: the Holodeck own-native world port
(`operation: questbook`, DaimonCards `create_issue`/`edit_title`/`set_status`).
The card has a plain title and description from the lexicon (`card_title`, the
consequence and the concrete next step) in that human's language; producer
text, identifiers and codes never enter it. Its UUID derives from the receiving
scope, incident and human, so a lost reply or a restart retries the same
operation and can never open a second card; the private delivery journal keeps
that incident-to-card link. When the incident resolves the card is set to done.
A card the human already completed is left as it is.

Who is responsible is data, not code: `responsibility_file` names an
owner-local `telecodex.alert-responsibility/v1` map, filled from the owning
records (pool seat owners, host owners, the being's human pairing):

```json
{"schema": "telecodex.alert-responsibility/v1",
 "paired_human": "human:<paired human ref>",
 "humans": {
   "human:<paired human ref>": {"questbook": {"socket": "/run/<holodeck world port>", "project": "<paired project UUID>"}},
   "human:<seat owner ref>": {"language": "es", "questbook": {"socket": "/run/<their world port>", "project": "<their project UUID>"}}},
 "resources": [
   {"producer": "^<pool producer>$", "resource": "^<seat>$", "human": "human:<seat owner ref>", "record": "pool seat owner"}]}
```

The first resource rule whose `producer` and `resource` patterns both match
names the human; anything unmapped belongs to the paired human. A card for
another human goes only to that human's own Questbook lane, where the Questbook
rechecks this being's current access on every operation. A human without a lane,
or whose Questbook refuses this being (`unrouted` / `refused` in the Sessions
`local_cards` diagnostics, retried after five minutes), gets no card, and nothing
is redirected to another Questbook: the audience is never widened.

The Telegram notice is still sent; once the card is confirmed it only says what
is affected and points to the card ("Te dejé una tarjeta en tu Questbook…", or
that the responsible person has one) instead of repeating the details. Without a
confirmed card the complete plain notice is sent as before.

## Daimon report

Each successful observation also writes the owner-only
`state_dir/alerts/daimon-report-SELECTION.json` (`telecodex.daimon-alert-report/v2`): the
open daimon-handled incidents of this scope with their producer summary, action,
codes, whether it is one for the person (`for_the_person`) and how they were told
(`told`, as in `view.json`; null while no notice was given), bounded to 40 with explicit truncation.
When they are more, it takes the gravest of every producer, then the second of each, and
the latest to begin among equals (`source_at`), so a producer with many open ones does not
hide another's. An update of a text puts no incident in or out, and the order is fixed: the
heartbeat wakes the daimon only for what changed. It chooses among the open incidents that
the receiver reads, at most 200 in all its scopes; beyond those `truncated` is all it says.
It is a producer projection, not an instruction. Select it as a heartbeat Reports
source with the pointer `/incidents` (see interaction-heartbeat.md), which leaves its clock out, so changes
reach the daimon's general conversation through the existing finite producer; no
new scheduler, wakeup or autonomous reply is introduced here. A report write
failure is labelled `daimon_report_state = unavailable` and never blocks delivery.

A producer whose incidents are only the daimon's publishes into a separate
daimon-only scope with no route in the service, so the service creates no
delivery for it. List that scope in `alerts.daimon_scopes` (at most sixteen,
never the receiving scope) and grant the receiver's credential `read` on it.
Its open incidents then enter the same report whatever their code or severity,
with their `receiving_scope` and `for_the_person: false`. They never enter the
Sessions view, menu attention, Questbook or a Telegram notice and cannot be
acknowledged from Sessions. A resolved one simply leaves the report, so a repair
leaves nothing for the human to see. This also works with `deliver = false`, so
a read-only receiver can carry the daimon's report beside another one that
delivers to the human. Adding a daimon scope does not change the delivery
journal binding.

A body whose human chose no Telegram bot tells them by the core all the same, with no last
resort. With `deliver = false` it has no sender, so it carries only the daimon report and
the Sessions view. With `deliver` and no `[alerts.core]` it refuses to start.
A web-only application (`application_id`, Telegram disabled) accepts exactly the one that
only reads, with `alerts.enabled = true`.

## Delivery and uncertainty

The owner-only `state_dir/alerts/delivery.sqlite3` journal binds credentials,
service, scope, adapter, bot and receiving authority. A local intent and the
service's atomic uncertain claim precede what is told. Only a fresh successful claim
permits it. Restart, parallel workers, read refresh and lost claim replies
never permit a second one. What its surface accepted is delivery evidence, not human reading.

Persist the safe outcome before returning it to the service. Lost
receipt replies are reconciled from that journal, without another send. A crash
between sending and recording its reply stays uncertain. Preserve those records
for explicit reconciliation; no automatic replay or paid recovery is provided.
A cut between the claim and what is given is gone on with. Who offers a notice writes it first in
`given`, so an attempt that is `claiming` and is not there was offered to nobody. One that still
waits in the service is claimed again with the same request, which the service gives to one alone.
One that the service says was claimed with this same request is of this attempt: its first and only
offer is made now, as the incident is now, also where it ended with work that may be lost. One that
was claimed with another request is of another. What nobody can prove (`claim_unconfirmed`, of a
release before this one, or a service that does not have it) is never told again by itself. After
ten minutes it is in `deliveries_unknown` of `view.json` and in what the daimon is reported, also
once its incident ended, until somebody who looked says what came of it: `--settle DELIVERY failed`
(nobody was told) or `uncertain` (it cannot be known).
**A notice has one state, in this journal, and only the service that runs ends one, in one step.**
`--settle` leaves what was decided (`decided`) and the service applies it at its next look; or it answers
`told`, where it was being told already, and nothing changes. `given` is written only while the attempt is
still the same, without an end and without a decision. What is settled and still waits at the service is
claimed with the request of this attempt and ended there, and nobody is told.
A receipt that the service refuses for good (`REFUSED` in `alerts/receiver.py`) stays in the journal and
holds nothing else.
Uncertain/failed local outcomes remain visible even after the service is readable
again. Only what ended at the service too (`receipted`, `closed`) is erased, after 30 days;
unconfirmed entries are retained and a 10,000-entry admission cap fails visibly.

Keep the journal where another release of this service is installed, also an earlier one. Before changing software, back up the
delivery SQLite file with its online backup API and verify integrity.

## Sessions and acknowledgment

`GET /api/alerts` is separate from native `GET /api/state`, so a native failure
cannot hide incidents. Both use the existing signed Telegram launch, short-lived
cookie/Bearer session and live receiving grant. Observation is labelled available,
stale or unavailable; missing worker observation is explicitly unobserved.
The compact Operations disclosure retains literal producer text, freshness,
processing, delivery and acknowledgment separately.

**What concerns the person is decided once.** Of each look at the service there is one selection
(`Receiver.select`), published together with the rows that it came from. Telegram's sending, the Sessions summary, the Conversation badge and its
list, the launcher and the app (`alert.list`) all read it and none selects again, in the
words of the lexicon. None of them counts what the daimon handles. The Conversation gets only
that. In Sessions, the incidents as their producers wrote them are in a closed "Technical
record", with their open, acknowledgment and delivery state and without a count. An
acknowledgment takes the notice away from all of these places after confirmed acceptance; it
does not resolve the incident, and it withholds no first notice in Telegram: one acknowledged within
its grace is still told there once. It counts where it is shown from the next look. When the last look is old or failed they say that it is not
known, and repeat nothing.

Refreshing reads the service's durable acknowledgment state.

History is a bounded receiving view, not deletion. The service owns retention;
the installed core's 30-day policy only prunes eligible old resolved incidents
without pending/uncertain delivery on new-incident admission. Open work and
uncertain receipts stay retained. There is no browser clear-all operation.

`POST /api/alerts/acknowledge` also requires HTTPS Origin and CSRF, bounded closed
IDs, an explicit user click and the service's scope grant. Request IDs survive
rerenders; the service records them idempotently. Acknowledgment means neither
producer resolution nor human reading, and starts no processing. Controls are
disabled on stale/unavailable observations; ambiguous actions require inspection.

## Qualification and remaining live evidence

`tests/dashboard_alerts_io.py` runs real HTTP/SQLite/process journeys against the pinned
core: scope filtering, pagination, two receiving consumers, lost claim/receipt
replies, restart, resolution, grant/credential changes and authenticated Sessions
reads/actions with native state unavailable. Its Telegram sender is fictional.
CI checks out and builds the exact published core; missing core fails the tests.
`tests/dashboard_ui.js` exercises the shipped bootstrap, independent alert read,
literal hostile text and stable acknowledgment request IDs.

Real receiving acceptance remains separate: a fictional provider failure must
produce a real Telegram receipt and authenticated Sessions incident while work
remains preserved, including with Sessions closed. Restore access and explicitly
resume HMK; observe completion and resolution. Keep phone acceptance, another
body's skill/resource adoption and automated tests as distinct evidence in #82.


## Follow attention from Apps to the incident

The same `attention_projection` drives the launcher card/banner
and Sessions summary. Only what concerns the person contributes. The compact
projection includes a count, at most three plain headlines in the human's language
(the alert lexicon's `headline` with whether the human needs to act) and matching
severity symbols. Producer summaries stay in the Sessions incident disclosure. Resolved incidents are not shown; acknowledgment remains separate from recovery.

An explicit `alerts.launcher_origins` list enables **only** the read-only
`POST /api/alerts/attention` route for selected exact HTTPS origins. It validates
Telegram's current signed launch for this receiving bot and rechecks the existing
human grant before and after reading the snapshot. It issues no session/control
credential, cookie or write capability. Other Sessions routes retain their original
Origin/authentication requirements. Proxies must expose only this exact POST route,
limit bodies, preserve Origin and prevent ambient credential forwarding. No private
attention enters the public app catalog, browser storage, URLs or logs.

Signed launches retain the existing five-minute validity budget. An expired launch,
revoked grant, unavailable route or stale observation cannot certify clear state:
the launcher removes summaries and shows unknown, inviting the user to reopen or
check Sessions. Non-Telegram anonymous browsing carries no private alert summary.
The current receiving adoption is CompAII-only; another bot needs its own configured
route and signature/grant verification, not reuse of this body's credentials.

## Incident dates in Sessions and Interaction

Each incident shows its original **Issued** date (`projection.source_at`) and,
when different, its latest **Updated** date (`projection.updated_at`). Dates use
the viewer's local timezone, with an ISO timestamp on the time element. Polling
and receiving timestamps never replace the issue date; missing or invalid source
dates are explicitly unavailable. Dates appear on both active and resolved cards.

Old open incidents do not expire merely because of age. A stale observation is
not proof of recovery. Reconcile the owning producer or its explicit retirement
after verified successor coverage; preserve receipts and original provenance.
Resolved incidents remain in the bounded, initially collapsed history and do not
contribute to active attention. This display change performs no acknowledgment,
resolution, deletion or replay.
