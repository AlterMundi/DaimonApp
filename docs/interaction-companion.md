# Enrolled conversation devices

The selected device uses the existing integrating conversation and original
input/audio APIs. It has no native session owner, Telegram polling consumer or
independent model client. This enrollment is the receiving credential primitive
for daimon-integrators#4 and AlterMundi/daimon-matrix#313; the local button,
capture/playback state and physical-device qualification remain Integrators work.

An operator explicitly enables the receiving route in the private dashboard
configuration:

```toml
[companion]
enabled = true
grants_dir = "/absolute/private/companion-grants"
```

Enroll the actual selected device using the existing receiving configuration:

```sh
python -m dashboard.companion --config /private/dashboard.toml enroll \
  --label "Selected button" --output /private/new-device.json --seconds 86400
```

The command checks the actual allowed human and owned integrating entry before
publishing an expiring grant. It creates a new owner-only device credential file;
it refuses an existing output. Standard output contains the opaque grant ID,
scope and expiry, never the credential. Transfer only that private device file
through the selected authorized access route. Do not copy bot credentials,
native authentication, other session history or the server grant directory.

For a device of the person that has to go on without anybody's care, use
`--until-removed` instead of `--seconds`. Its grant has no end (`"expires": null`):
it keeps its access until `revoke GRANT_ID`, which ends it at once. It is bound to the
application, its address and its registered human (`shared_auth.human_ref`, also with no
Home; by default `human:telegram:NUMBER`), not to the settings of the receiving profile:
an update or a change of those needs no `reauthorize`. It needs no Home, so it also works where the
login of the person cannot be reached. Its device file says `"expires": 0`. There is
nothing to renew in it, and a read-only monitor cannot have it. A release from before
this option refuses that one grant and reads the others as before.

The device file supplies the exact HTTPS origin/prefix, `Authorization: Companion
TOKEN` and `X-Dashboard-CSRF` value. POST requests retain the exact configured
`Origin`. Input UUIDs, immutable clip hashes, source/revision reply references and
receipt-only recovery use the existing [original-input contract](interaction-input.md).
Selected audio uses the [existing source-linked speech contract](interaction-speech.md).

The server permits conversation sources, original history/status, pending request
reads, original text/finalized voice, explicit destination selection and selected
audio. It denies Sessions administration, global Stop/Resume, approvals and login
exchange. An explicit device credential never falls back to a browser's ambient
Telegram session. The native controller independently enforces the existing
human/entry/enrolled-target profile; model output cannot authorize an unlisted
destination. Underlying work retains that actual owner's selected environment.
This is not a child enrollment or a new sandbox for an adult development profile.

Grants bind the selected bot, HTTPS origin/prefix and actual receiving authority.
The live human grant and device record are checked again after private I/O,
including synthesis. Changed authority, expiry, disabled device access, unsafe
records or revocation deny the next request. Restart retains grants without a
new token or model call. The default lifetime is one day, bounded to 30 days, or none with `--until-removed`;
renewal is an explicit owner operation. Disabling the route does not erase records.

Extend an existing interaction-only button enrollment without replacing the
credential or its saved capture identity:

```sh
python -m dashboard.companion --config /private/dashboard.toml renew GRANT_ID \
  --seconds 2592000
```

The receiving expiry is authoritative for this button client; the unchanged
credential file retains its original issuance metadata. Renewal requires the
same live human, bot/entry authority, scope and CSRF, and an expiry later than
the existing one, at most 30 days from now. Expired retained grants may be
explicitly renewed; revoked or absent grants cannot be recreated. Renewal and
revocation share an owner mutation lock: a busy operation reports failure rather
than racing a deletion. No automatic renewal, media, model call, device restart
or permission expansion occurs. Read the returned receiving expiry in the local
operation receipt. A read-only browser monitor instead requires a newly enrolled
file when its client-side expiry is reached.

A receiving-profile change deliberately invalidates the old grant. After the
owner has qualified the selected new profile, adopt it for one existing device:

```sh
python -m dashboard.companion --config /private/dashboard.toml reauthorize GRANT_ID \
  --previous-authority EXACT_RETAINED_PREVIOUS_AUTHORITY_HASH
```

This owner-local command requires an unexpired retained grant, the exact previous
authority and the same currently allowed human, then verifies the live owned
entry. It preserves device bytes, scope, CSRF, lifetime and captured client
identity. HTTP requests and ordinary renewal cannot perform this migration.
Revoked, absent, foreign-human and expired grants are refused. Repeated adoption
of the already selected profile reports its current state without another write.
The owner migration shares the existing mutation lock with renewal/revocation.
It creates no media, model execution or automatic access migration.

Revoke the selected grant using its opaque ID:

```sh
python -m dashboard.companion --config /private/dashboard.toml revoke GRANT_ID
```

Revocation durably removes its record. An identical retry establishes the same
durable absence; it does not recreate a credential. Audio already received by a
device cannot be recalled, and serving audio does not establish hearing.

`tests/dashboard_companion_io.py` exercises actual private files, HTTP and speech
helper/cache with synthetic identity and provider peers. It covers administrative
route refusal with an ambient full session, exact Origin/CSRF, profile changes,
expiry, reconnect and revocation during synthesis. It also checks interrupted
revocation retry and durable publication in newly created directories.

`tests/dashboard_companion_native_io.py BINARY` additionally uses the actual
native-controller process, SQLite and synthetic native/ASR peers for original
text and a committed voice question answer. An unlisted destination remains
unrouted; revoked requests are refused before voice buffering or ASR. Both
fixtures use zero inference. They do not prove a physical button, audible output
or real Telegram device acceptance.

## Browser access

Mount the trusted conversation on the receiving registered home and reuse its
existing [shared login](https://github.com/nicoechaniz/daimon-cluster/blob/main/docs/design/home-browser-client.md#trusted-application-identity)
at `https://auth.dmn.homes`. The browser keeps the home's HttpOnly session;
no credential file, browser token store or additional pairing service is used.
The receiving backend checks `/access/identity` on that exact home, matches its
verified human to the existing native receiving human, and enforces the same
interaction-only permissions. Expiry and revocation stay with shared auth.

The adapter reuses a bounded set of idle TLS connections. Every identity lookup
still sends the current browser session cookie to the selected Home. It retains
no identity response or cookie at the transport layer and follows no redirects.

Enable the receiving adapter with `[shared_auth]`, `enabled = true`, an exact
`home_origin`, and `entry_path = "/interaction/"`. Add that exact home to
`additional_origins`. The selected proxy strips only the entry prefix, preserves
Host/cookies and supplies `X-Forwarded-Prefix: /interaction`. Mount `/access/*`
and `/access-client.js` on the existing home gateway. The clean entry redirects
to the standalone conversation and shared sign-in returns to that same path.
`artifact_access = true` additionally permits the receiving conversation's
existing generated-file downloads; administration and approvals stay separate.

### Native request decisions for the paired Home human

`shared_auth.native_decision_access = true` explicitly permits that verified
receiving human to decide native requests in Conversation, including approval
choices and an offered per-request cancellation. It defaults to false. The
existing Home actor kind/reference and current native human must still match;
the operator selects this action permission separately from appearance, session
workspace access or merely being signed in. No new login, device enrollment or
native owner identity is created.

The permission covers only existing request decision routes. Every action keeps
the original request ID, binding, full reviewed revision, offered action,
Origin/CSRF and canonical receipt/retry checks. Global Stop/Resume, Sessions
administration and unrelated controls remain denied. Conversation metadata
reports `can_decide_requests`; it is a capability hint, never write authority.
The existing request controls show decisions only with that capability, preserve
the draft and require full review before one explicit click. A capability update
also fences an already-rendered cancellation action.

Companion device credentials and monitor grants keep their current restrictions,
including when sent alongside an ambient Home cookie. This option neither adds
the permission to those grants nor changes another pair's configuration. Limited
Conversation clients retain their existing question-answer route and inspectable
approval text. Missing or malformed policy cannot grant a native decision.

Mounted Home/device fixtures exercise allowed decisions through the unchanged
Provider framing, default denial, wrong CSRF/actor and forbidden administration.
The shipped Chromium controller fixture accepts
`QUALIFICATION_HOME_DECISIONS=allowed` or `limited` for320px review/decision/draft
checks and capability changes. These use synthetic identity/native responses;
actual paired-human sign-in and a real offered approval remain separate evidence.

`alerts_access = true` optionally adds a read-only operational-alert list at
`GET /api/interaction/alerts`. It defaults to false. The Conversation badge and
list reuse the same receiving Alerts projection and attention rules as Sessions
and the Apps menu. The shared SSE carries separate `alerts` and `conversation`
invalidations. A conversation update skips the Alerts read, and an Alert
observation skips the conversation refresh. The first authorized event on
connect or reconnect includes both available channels. Subscribing does not
initiate observation. Opening the badge is explicit and
leaves the draft and playback nodes intact. Shared-home access cannot acknowledge
incidents or invoke Sessions controls, and existing device grants are unchanged.
This grant does not activate model attention or automatic incident handling.

Visible standalone answers expand through the existing immutable source/part
endpoint without requiring a Read reply click. Intersection-driven reads use at
most two automatic readers and do not block the next text/voice input. Completed
text is kept only in the current page; ordinary metadata refresh does not fetch
it again. Changed source revisions cannot apply late text to their replacement.
Part reads retry a short network or gateway interruption within the existing
request deadline. Every retry keeps the same revision and offset; a changed
revision or a submission follows its existing recovery path.
Hidden pages stop starting further parts and resume pending reads in foreground.
Very long answers retain Continue reading after the bounded automatic expansion;
manual reading remains available when the browser lacks intersection observation.

The enrollment commands above remain for physical Talk clients and the selected
read-only monitor. They are not human browser onboarding.

### Web-only receiving instances

The same web application supports a native receiver with `telegram.enabled=false`
without creating a bot, requesting a token, calling `getMe` or registering a menu.
In the dashboard configuration omit `bot_id`, `bot_username` and
`miniapp_short_name`. Set `application_id` to one stable, canonical UUID selected
for that receiving instance. This is a scope identifier, not an account or grant.
The native receiver still supplies its actual configured human/destination and
existing native user authorization. Historical database field names do not
require a Telegram account or transport.

Reuse `[shared_auth]` and the registered Home route above. Configure `human_ref`
as the **exact existing authoritative human reference** returned by shared login
for this pairing. The App compares that reference and separately rechecks the
native human grant. Do not fabricate a human reference, map one child's identity
to another, infer it from a name, or substitute a hostname for identity. Missing
signed pairing or Home registration is an onboarding dependency, not permission
to create another login. These settings grant no access by themselves.

The Homes `dm.home-identities/v1` adapter also supports explicitly registered
`human:local:<canonical UUID>` actors without Telegram. Reuse its existing Home
registration, owner credential, approved-browser/passkey and pairing routes;
select the exact registered reference here. The provider inference account is
independent of the human actor. No bot ID, adult identity reuse or fabricated
Telegram reference is needed. The owning contract is
[Humans without Telegram](https://github.com/nicoechaniz/daimon-cluster/blob/2b7467c5188c1a4b2211be1a0418c57cc8239a68/docs/design/home-shared-login.md#humans-without-telegram).

Owning hooks: Cluster `homes.authority.NativeAuthority.actors()` and `paired_human()`.

`application_id` cannot coexist with bot fields, an enabled native Telegram
transport, or enabled Telegram Alerts/Traffic adapters. The Telegram launch and
attention exchange endpoints refuse this mode before signature validation.
Existing shared-login Host/Origin/CSRF checks, per-actor workshop storage, device
grants and native execution remain in use. The application UUID participates in
device authority, web binding and shared-login CSRF, together with the exact
registered human reference: changing either invalidates those scopes without
rewriting a journal. Existing bot configurations preserve
their previous binding bytes and defaults. Telegram menu CLI operations refuse
web-only configuration before reading a receiver token or issuing network I/O.

Explicitly disabled Telegram is part of the receiving authority fingerprint.
Enabling or otherwise changing that setting after startup invalidates existing
web/device access until the operator requalifies the receiver; a cached startup
identity cannot keep the web-only scope alive. Legacy enabled/default receiver
fingerprints retain their existing bytes.

For the four children's receiving route, Clúster owns signed native admission,
actual per-child human grants and registered HTTPS Home entry. App owns this
configuration contract, the existing avatar/Voice workshops and provider routes.
Keep each being's own identity/history/storage and authorized account custody;
no bot-shaped placeholder values are needed. Configuration and synthetic HTTP
qualification do not establish child login, voice hearing or physical acceptance.

### Minimal general Conversation bootstrap

Basic private Conversation does not depend on running Matrix social/group
services, a canonical Matrix running lease, Tribe reader selection, School/Oca,
Drive, workshops, dashboard fleet controls or voice. `App::bootstrap` initializes
the authorized owner's missing local entry metadata; `Provider` reads that
SQLite database and the authenticated local owner socket. Signed own identity
and authoritative Home pairing still belong to their existing owners; an offline
identity file by itself does not create a browser grant. Preserve all existing
identity, credential, session and native home files.

Use the receiving instance's own retained Codex configuration/account. The
minimal native fields below are a TEMPLATE: `OWNER`, `CHAT` and `TOPIC` mean
existing operator-selected authorized local IDs, not Telegram identities. Reuse
those stable values; do not replace them to repair an uncertain operation.

```toml
db_path = "/private/own/telecodex.sqlite3"
startup_admin_ids = [OWNER]

[telegram]
enabled = false

[codex]
binary = "/path/to/selected/codex"
default_cwd = "/path/to/own/workspace"
shared_app_server = true
# Required for the control socket and Interaction; preserve selected model/profile.

[session_control]
socket_path = "/private/own/control.sock"
human_id = OWNER

[interaction]
human_id = OWNER
chat_id = CHAT
topic_id = TOPIC
# No targets, Matrix adapter or Telegram projections are required.
```

Start the existing selected listener as its own user, with its own `CODEX_HOME`:
`CODEX_HOME=/path/to/own/.codex /path/to/selected/telecodex /private/receiver.toml`.
Observe readiness without a model/priming input:
`/path/to/selected/telecodex --control /private/receiver.toml presentation list 0 0`.
The first real human input uses the ordinary native creation/admission path;
never seed raw session rows or manufacture a human message.

For the web process use `dashboard/config.example.toml` with its actual receiver,
native home, state root and registered origin. Omit all bot identifiers; select
one stable `application_id` UUID. Set exact `[shared_auth]` `enabled=true`,
`home_origin`, `entry_path="/interaction/"` and registered `human_ref`; add that
origin to `additional_origins`. Keep unneeded bot Alerts/Traffic adapters off.
Start with the existing environment:
`TELECODEX_DASHBOARD_CONFIG=/private/dashboard.toml python -m uvicorn dashboard.app:create_app --factory --host 127.0.0.1 --port PORT`.
Reuse the registered Home proxy: strip only the mount prefix, preserve Host and
cookies, and supply `X-Forwarded-Prefix: /interaction`. The clean HTTPS entry
returns to the same conversation after normal shared login. Operator startup,
actual authorized read/write and a child's device acceptance remain distinct.

Source evidence: `src/app.rs::App::bootstrap`, `src/app/tests.rs` cold-entry and
disabled-Telegram bootstrap cases, `src/main.rs` owner-control CLI,
`dashboard/provider.py::{authorized,presentation}`, and
`dashboard/companion.py::application_identity`. The web-only actor/binding tests
retain changed-config, foreign-actor, Origin/CSRF and Telegram-launch refusals.

## Standalone read-only routing monitor

The existing browser UI also supports ?view=monitor without Telegram. An
operator enrolls a separate, expiring monitor_readonly credential using the
same receiving grant service:

    python -m dashboard.companion --config /absolute/dashboard.toml enroll \
      --label "Selected monitor" --scope monitor_readonly \
      --seconds 86400 --output /absolute/private/monitor.json

Open the configured Sessions URL with ?view=monitor, then select that private
credential file. It must belong to the exact origin and receiving prefix. The
browser keeps it in the current tab's session storage so a reload can reconnect;
it is never put into a URL, query string or public artifact. Keep the file private
and use the existing revoke command to withdraw access.

This mode reuses the Conversation renderer for retained originals, Telegram
transcripts, exact routing traces and correlated replies. It has no message,
route-selection, question-answer, playback or session-control authority. The
server rejects every write and administrative route even if the browser also
has an owner cookie. Existing interaction-only device grants remain unchanged
and can inspect only their own canonical input traces. Enrollment does not start
media, models or a browser; opening a selected monitor is an explicit operator action.

The monitor displays the operator-assigned source label returned by the receiver, so a separately enrolled experiment can be visibly distinguished from the ordinary conversation. Credential-file labels do not determine the displayed source.


Receiving-profile adoption also affects configured Alerts and Traffic companions:
both retain fingerprints separately from device grants. Reauthorizing a device
does not requalify their journals. Before selecting a changed profile, exercise
all configured receiving constructors and reconcile their exact dependencies.
For an ASR-command-only change, verify the same bot/human, Alerts endpoint and
credential, receiving scope, adapter, traffic meter and producer before adopting
new fingerprints. Preserve delivery attempts/receipts, menu selection/pending
state, traffic incidents and outbox; never clear or recreate them to bypass a
binding mismatch. A listener successor must retain native writers/goals and
collectors independently of this web-side requalification.


The read-only monitor presents a virtualized horizontal conversation graph.
Inputs and routing share the integrating conversation lane; work sessions have
separate lanes keyed by retained target identity, even when labels match. New
observations append to the right; stable source IDs update their own nodes.
Each node retains at most the first300 Unicode characters and opens the existing
saved-input/reply inspector. Declared instruction coverage is required before
linking a session reply to an input; an earlier result must never acquire an edge
from a later correction. Integrator replies without a retained exact input link
remain visibly unlinked.

The first saved-history layout reconstructs input/workflow relationships rather
than inventing historical timestamps. Later placement reflects browser observation
order. Scrolling, keyboard navigation or selecting a step pauses automatic follow;
Return to live resumes it. The existing foreground refresh reads at most six closed
input traces per cycle, rotating through retained inputs independently of open
inspectors. No extra poller, model session, routing action or media is introduced.
The graph resets with the existing credential/binding invalidation path.

## Conversation portrait and activity

The standalone client adds a decorative ASCII portrait and evidence-based activity
indicators. See [the avatar contract](interaction-avatar.md) for source attribution,
freshness, finite motion, optional hint limits and qualification. This presentation
adds no enrollment, device grant, native owner or capture authority.

## Presentation profiles

Set `companion.presentation_profile = "simple"` (default) or `"explorer"` in the
receiving dashboard configuration. Enrollment may select the device's initial
presentation with `enroll ... --profile explorer`; credentials themselves do not
supply authority for this setting. Existing grants without the field use the
configured default without rewriting credentials or changing their audience.

The receiver returns this setting as `presentation_profile` on the conversation
response. Simple starts its bottom diagnostic panel collapsed; explorer starts
it open. Both may open/close the same read-only evidence. Refresh preserves the
person's panel choice until the selected profile or credential/binding changes.
The portrait, readable text/voice interaction and live questions stay in the main
area in both modes. Forged query parameters or client-file preferences cannot
change the receiving profile or expand its grant.

A profile is presentation, not a child account or a permission tier. Device
credentials continue to deny Sessions administration, direct native-request
decisions and approvals; read-only monitors still reject all writes. Owner
control remains separately authorized. Actual child enrollment/sandbox policy
and native mobile/badge clients remain later work.

## Recover a message that was not sent

A current saved original can expose **Try again with #Topic** when the receiver
knows that its selected instruction never reached native admission. This action
uses the same original and instruction IDs, the existing recovery transition and
current owner/entry/admission checks. It creates no replacement human utterance,
source transcript or task. Duplicate clicks cannot submit an accepted, queued
or uncertain instruction again. A lost recovery acknowledgment requires a saved
status check before another action. Read-only clients can inspect saved status
but cannot recover. Retired originals, unrelated instructions and held targets
remain unavailable. The action is explicit; loading a page does not resend work.

`POST /api/interaction/inputs/UUID/retry` accepts the current `binding` and exact
`instruction` offered in that original's `recoveries`. It uses the same scoped
conversation credential and CSRF check as destination selection. Existing
`/interaction retry` semantics remain unchanged; this is their first-client
adapter, not permission to replay an uncertain result.

Human-task Dismiss uses POST `/api/interaction/tasks/{id}` with the existing
interaction identity, CSRF token, current entry binding and exact task revision.
The only action is `dismiss`; arbitrary state changes and native decisions are
not supported. Monitor grants remain read-only and have no task access. The
receipt records human attention cancellation, never work completion or approval.

## Explicit session workspace permission

The session workspace is a separate optional capability of an existing
`interaction_only` grant. It defaults to false for both shared Home access and
Companion devices. Enable `shared_auth.workspace_access = true` only for the
selected paired-human app experience. Existing Companion devices use the same
owner-local grant writer:

```sh
python -m dashboard.companion --config /absolute/dashboard.toml workspace GRANT_ID --allow
python -m dashboard.companion --config /absolute/dashboard.toml workspace GRANT_ID --deny
```

New explicit device enrollment also accepts `--workspace-access`. The
[session workspace](interaction-session-workspace.md) keeps the conversation,
input pin and Raw view within the same exact session binding. Read-only monitors
never gain this permission. It grants neither Sessions
administration, Stop/Resume nor funding controls. Expiry, actor and receiving
binding checks continue to apply. Inventory reads recheck permission after I/O.

New text and ordinary recorded-voice inputs carrying a `session:` destination
require workspace permission before retention/admission. Revocation blocks new
pin captures and workspace reads; it does not cancel existing work or change the
existing same-original recovery contract. Captured originals never silently
change destination. Avatar's independent foreground/delegation scope is unchanged.
A published capability is not receiving selection or phone acceptance.

A native Matrix transport actor, route, credential or funding-owner change also
requires this same-scope companion requalification before web recovery is complete.
The `native_host_restrictions` execution policy is excluded from dashboard access
identity: CPU, memory, task, private-tool and filesystem ceilings remain validated
and enforced by the native executor. Adding or changing that one policy must not
invalidate Alerts, Traffic, menu state or existing device/Home access. All other
transport and receiver fields retain their original binding. Reload the native
listener through its existing scoped route to adopt changed execution policy;
a stable dashboard fingerprint does not prove that a running listener loaded it. Compare the retained exact
preimage with the selected profile, qualify unchanged actor/credentials/grants,
preserve all journal outcomes and reload only the affected web service through
its existing voice-idle fence. A healthy `/health` alone does not establish
Conversation readiness: verify the owner input-list read and anonymous access
denial. Device sign-in cannot repair a stale server authority binding.
