# Daimon Alerts receiving adapter

Telecodex consumes `daimon-alerts/v1` from
[AlterMundi/daimon-alerts](https://github.com/AlterMundi/daimon-alerts), pinned for
qualification to `281576877cc778bc3eb051a3c002f5072c59946c` (contract revision 1.1). The
vendored schema is `dashboard/contracts/daimon-alerts-v1.json`, SHA256
`d2554157fd61715375dbf342dc723e310549183de8f9d18d5c803ec90f7b9be9`.
Schema origin is that repository's MIT-licensed consumer contract. Keep the pin,
schema and integration fixtures coherent when extending the protocol.

The optional receiving companion runs in the existing Sessions sidecar lifespan.
It continues while the Mini App is closed, independently of native model turns.
It neither consumes Telegram updates nor touches native goals, Stop, processing
cursors, provider selection or recovery. Daimon Alerts owns producer observation;
the companion observes its availability and performs receiving delivery only.

## Configure and qualify

Add the commented `[alerts]` section from `dashboard/config.example.toml` to the
owner's private Sessions configuration. Enable it explicitly; provide loopback
`base_url`, an owner-only regular `token_file`, the exact `receiving_scope` and
`adapter_id`. The service credential requires `status`, `read`, `acknowledge`,
and, for delivery, `deliver` and the matching adapter association. These IDs are
bindings, not identity proofs or new grants.

The existing receiving configuration supplies the control human, allowed-user
database and bot token-file reference. Qualify read-only mode first with
`deliver = false`. This private probe makes no Telegram send or native request:

```text
python -B -m dashboard.alerts --config /private/dashboard.toml
```

Set `deliver = true` after grants and destination qualify. Before claiming an
intent, the adapter checks `getMe` against the configured bot ID/username. Delivery
goes only to its currently allowed control human's private bot chat; v1 has no
verified topic/session association, so it never invents one. Credential rotation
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

Telegram notices are for the paired human, not operators. Each one is a short
plain message in the human's language: what is affected, the consequence for
them and whether they need to do anything ("No hace falta que hagas nada; me estoy
ocupando." when the daimon handles it). Producer summaries and actions, incident
and producer IDs, problem codes and recovery instructions never enter it; they
stay in the Sessions Operations disclosure (the diagnostic area) and the daimon
report below. `dashboard/alert_notice.py` is generic over the data lexicon
`dashboard/alert_lexicon.json`: add a language or subject there without code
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
`state_dir/alerts/daimon-report.json` (`telecodex.daimon-alert-report/v1`): the
open daimon-handled incidents of this scope with their producer summary, action,
codes and whether the human was told, bounded to 40 with explicit truncation.
When they are more, it takes the gravest of every producer, then the second of each, and
the latest to begin among equals (`source_at`), so a producer with many open ones does not
hide another's. An update of a text puts no incident in or out, and the order is fixed: the
heartbeat wakes the daimon only for what changed. It chooses among the open incidents that
the receiver reads, at most 200 in all its scopes; beyond those `truncated` is all it says.
It is a producer projection, not an instruction. Select it as a heartbeat Reports
source with the pointer `/incidents` (see interaction-heartbeat.md) so changes
reach the daimon's general conversation through the existing finite producer; no
new scheduler, wakeup or autonomous reply is introduced here. A report write
failure is labelled `daimon_report_state = unavailable` and never blocks delivery.

A producer whose incidents are only the daimon's publishes into a separate
daimon-only scope with no route in the service, so the service creates no
delivery for it. List that scope in `alerts.daimon_scopes` (at most sixteen,
never the receiving scope) and grant the receiver's credential `read` on it.
Its open incidents then enter the same report whatever their code or severity,
with their `receiving_scope` and `human_notified: false`. They never enter the
Sessions view, menu attention, Questbook or a Telegram notice and cannot be
acknowledged from Sessions. A resolved one simply leaves the report, so a repair
leaves nothing for the human to see. This also works with `deliver = false`, so
a read-only receiver can carry the daimon's report beside another one that
delivers to the human. Adding a daimon scope does not change the delivery
journal binding.

A body whose human chose no Telegram bot can still run this read-only
receiver: with `deliver = false` and no bot in the receiving configuration it
has no sender, so it carries only the daimon report and the Sessions view.
Delivery and `menu_attention` refuse to start there instead of guessing a bot.
A web-only application (`application_id`, Telegram disabled) accepts exactly
this receiver with `alerts.enabled = true`; it still refuses `deliver`,
`menu_attention` or a bot in the receiving configuration.

## Delivery and uncertainty

The owner-only `state_dir/alerts/delivery.sqlite3` journal binds credentials,
service, scope, adapter, bot and receiving authority. A local intent and the
service's atomic uncertain claim precede Telegram. Only a fresh successful claim
permits sending. Restart, parallel workers, read refresh and lost claim replies
never permit a second send. Telegram calls are plain text and use the existing
private-chat cadence; successful replies must identify the expected chat and a
positive message ID. API acceptance is delivery evidence, not human reading.

Persist the safe Telegram outcome before returning it to the service. Lost
receipt replies are reconciled from that journal, without another send. A crash
between sending and recording its reply stays uncertain. Preserve those records
for explicit reconciliation; no automatic replay or paid recovery is provided.
Uncertain/failed local outcomes remain visible even after the service is readable
again. Terminal service-confirmed journal entries may expire after 30 days;
unconfirmed entries are retained and a 10,000-entry admission cap fails visibly.

Keep the journal on software rollback. Before changing software, back up both the
Sessions and receiving delivery SQLite files with their online backup APIs and
verify integrity. Reuse the existing sidecar deployment/rollback procedure;
updating it does not require a native listener restart or coordinated global Stop.

## Sessions and acknowledgment

`GET /api/alerts` is separate from native `GET /api/state`, so a native failure
cannot hide incidents. Both use the existing signed Telegram launch, short-lived
cookie/Bearer session and live receiving grant. Observation is labelled available,
stale or unavailable; missing worker observation is explicitly unobserved.
The compact Operations disclosure retains literal producer text, freshness,
processing, delivery and acknowledgment separately.

**What concerns the person is decided once.** Of each look at the service there is one selection
(`Receiver.select`), published together with the rows that it came from. Telegram's sending, the Sessions summary, the Conversation badge and its
list, the Telegram menu, the launcher and the app (`alert.list`) all read it and none selects again, in the
words of the lexicon. None of them counts what the daimon handles. The Conversation gets only
that. In Sessions, the incidents as their producers wrote them are in a closed "Technical
record", with their open, acknowledgment and delivery state and without a count. An
acknowledgment takes the notice away from all of these places after confirmed acceptance; it
does not resolve the incident, and it withholds no first notice in Telegram: one acknowledged within
its grace is still told there once. Only a look that began after it can say else. When the last look is old or failed they say that it is not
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


## Apps menu attention

Explicitly enabling `alerts.menu_attention = true` projects this receiving human's
existing authorized alert snapshot into the **existing private-chat Apps menu**.
The menu URL and original label are retained privately for rollback. The receiver
refuses another app selection, a changed destination, different human/bot binding
or an externally changed label. It neither registers an app nor consumes updates.

Telegram's `MenuButtonWebApp` exposes text and a URL, without an icon color or
animation field: https://core.telegram.org/bots/api#menubuttonwebapp . The supported
indicator is therefore a colored emoji in the label: red for error/critical, orange
for warning, blue for information, plain Apps when clear. Only what concerns the
person requests attention. Acknowledgment does not resolve their conditions.
Unavailable/stale/unobserved or truncated observation displays a white unknown
indicator unless something known already concerns the person: then its severity is shown. Resolved incidents
are not shown and do not request attention. Rendering and refresh timing depend on Telegram clients.

The existing Alerts receiving loop owns this projection. Updates happen only on
attention transitions, at most once per minute, and respect the receiving traffic
cooldown. Menu errors are recorded independently and cannot break delivery. A lost
setter reply is reconciled by reading the current value; there is no animated
API polling or new notification consumer. The private `alerts/menu-attention.json`
retains original/selected values and observed time, distinct from human observation.
To roll back, disable the option and restore that record's original menu through
the existing operator authority after verifying the current binding and destination.

## Follow attention from Apps to the incident

The same `attention_projection` drives the Telegram menu, launcher card/banner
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
