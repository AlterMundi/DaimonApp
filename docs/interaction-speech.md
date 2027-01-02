# Speech rendering component

`scripts/speech_render.py` implements the read-aloud route renderer and its
retained result reader, supporting both Ratios (`local-command`, default when
configured) and OpenAI (`openai-realtime` backup). Preserve each receiver's
selected account, default voice and distinct saved OpenAI Live profiles.
NVIDIA/Qwen formats below document historical artifacts; they are not current
receiving defaults or permission to reactivate a provider. The helper does not
authenticate a human or grant conversation access. The canonical presentation
API validates source, actor and revision before synthesis; do not expose the CLI
as a public endpoint or let a model choose its binding.

The existing text result remains canonical. A future receiving caller must
validate the human, source result, session, audience and current correction
state, then derive an opaque receiving scope. Reuse that scope on reconnect.
The scope separates caches; knowing it grants no authority. Rendering a result
must never rerun worker work or delay the canonical text response.

Native providers may omit the optional agent-message phase. The current owned
integrating entry still presents those retained completed items through the same
canonical read/part API; a missing phase must not hide text that Telegram already
received. This compatibility does not enroll another work topic, invent request
coverage, or regenerate a response. Explicit commentary keeps its progress kind.

## Ratios local-command configuration

Ratios reads replies aloud through the generic `local-command` provider, with no
model paths or credentials in the repository. Create an owner-only (`0600`)
private route JSON file using absolute local paths:

```json
{
  "schema": "telecodex.speech-route/v1",
  "provider": "local-command",
  "model": "ratios-v2-es-ar",
  "voice": "profunda_octava",
  "language": "es-AR",
  "command": ["/absolute/private/local-tts-wrapper"],
  "digest_files": ["/absolute/private/model.weights"],
  "cache_root": "/absolute/private/speech-cache",
  "timeout_seconds": 45
}
```

The wrapper runs inside `unshare -r -n -p -f --kill-child=SIGKILL` (isolated
user, network and PID namespaces) with a minimal environment (`PATH`, `LANG`,
`LC_ALL`), stays in the renderer's process group so
supervisor timeouts or cancellations kill the entire descendant tree atomically
(45 s inner renderer timeout, 60 s outer supervisor deadline; observed baseline
synthesis took `9.4 s` for a `240`-character Spanish passage),
reads bounded JSON (`schema`, `text`, `language`, `voice`) on stdin, and writes
complete mono 16-bit PCM WAV (up to 48 kHz, bounded to 8 MiB and 120 seconds) to
stdout. Cache identity hashes `model`, `command[0]` bytes, and every regular
file in `digest_files` (missing or non-regular assets fail closed). Streaming
output is rejected (`streaming_output=true` refuses startup); `incremental_segments`
defaults to `true` (explicit `false` refuses startup) so replies target
240-character chunks with a certified lookahead boundary (a splitting target, not
a hard bound, because a whole Markdown span can exceed 240 characters).

### Reading default rule

**One-sentence rule:** Reading uses `speech_default` when set (`local` requires a
readable `local-command` route in `[speech]` and fails closed at startup;
`openai` uses `[speech_openai]`; `current` uses `[speech]`); when omitted,
`voice_services_only="openai"` retires legacy `[speech]` (refusing startup if
`[speech]` holds a `local-command` route without `speech_default="local"`), and
otherwise a readable `[speech]` binding is required (failing closed if
unreadable or missing) where `local-command` always wins over
`voice_services_default="openai"`. `#Rewrite` owns setting `speech_default` on
every installation and retiring the omitted-`speech_default` legacy branch at
activation.

| Setting | Decides | Notes |
| --- | --- | --- |
| `speech_default` | Which engine reads replies by default (`local`, `openai`, `current`) | Independent of ASR/Live. `local` requires a readable `local-command` route in `[speech]` and refuses startup on failure. |
| `[speech]` | Primary local/current read-aloud route binding | Active when `speech_default="local"`, `speech_default="current"`, or `voice_services_only` is unset. Never falls back to OpenAI on unreadable/missing file. |
| `[speech_openai]` | OpenAI `openai-realtime` read-aloud route | Serves as explicit OpenAI backup when a non-OpenAI reader is default, or primary when OpenAI is default. |
| `voice_services_default` | ASR / Live conversation default (`current` or `openai`) | Never overrides a configured `local-command` or `speech_default="current"` reading route. |
| `voice_services_only` | Retires legacy non-OpenAI ASR and legacy `[speech]` when `"openai"` | Kept for OpenAI-only retirement of legacy providers; combine with `speech_default="local"` for Ratios read-aloud + OpenAI ASR/Live. |

Server-owned reading selection:
- Failing local synthesis (including a transient missing or unreadable route file
  after startup) returns HTTP `503` with `X-Speech-Provider: local-command`,
  `X-Speech-Backup-Available: openai` (when configured) and zero automatic OpenAI
  fallback.
- Web clients never send a computed `speech_provider`. In the default state they
  omit `speech_provider` and `speech_backup` so the server decides. Only when a
  person explicitly chooses **OpenAI** in Conversation Settings for the current
  `binding` does the page send `speech_provider: "openai"` with
  `speech_backup: true` (resetting back to default on binding change or access
  reset). Whenever the configured reading default is not OpenAI (`local-command`
  or `current`), `POST /api/interaction/audio` rejects `speech_provider: "openai"`
  without `speech_backup: true` with HTTP `409` before any provider call. On
  unchanged OpenAI-only installations, legacy open tabs sending
  `speech_provider: "openai"` without `speech_backup` still receive
  `X-Speech-Provider: openai`.
- Native DaimonApp clients use `POST /api/gateway/v1/speech`: omitting
  `speech_provider` uses the server default; sending `speech_provider: "openai"`
  uses the explicit OpenAI backup.

## Current OpenAI configuration

Reuse the existing owner-only OpenAI credential file; do not copy a key into
arguments, browser data, this document or a second credential store. A private
route can select the already qualified OpenAI backup or default:

```json
{
  "schema": "telecodex.speech-route/v1",
  "provider": "openai-realtime",
  "model": "gpt-realtime-2.1-mini",
  "voice": "cedar",
  "language": "es-AR",
  "credential_file": "/absolute/private/existing-openai-key",
  "cache_root": "/absolute/private/speech-cache",
  "timeout_seconds": 60,
  "audio_cache_max_bytes": 67108864,
  "audio_cache_max_entries": 4096,
  "audio_retention_seconds": 3600
}
```

Keep each receiver's actual selected voice/account instead of copying this
example over later human choices. Realtime2.1mini uses the Realtime transport,
not a model-name substitution in `/v1/audio/speech`. When running OpenAI-only
without Ratios, the receiving dashboard selects `voice_services_default="openai"`
and `voice_services_only="openai"`; its `speech_openai` engine selects this
binding with `streaming_output=true`. When running Ratios by default alongside
OpenAI ASR/Live, keep `voice_services_default="openai"` and
`voice_services_only="openai"`, add `speech_default="local"`, and point `[speech]`
to the `local-command` route while keeping `[speech_openai]` as the explicit
Settings backup. Disable the legacy streaming-transcription route and retain the
separately qualified OpenAI transcription profile. This changes no native model
or other conversation.

The canonical stream emits validated mono24kHz PCM16 before response completion.
Realtime inherits the read-aloud instruction from the session. The response
does not repeat it or select a different voice. With no saved delivery
override, the built-in voice uses the provider's default voice settings.
OpenAI's maintained [speech route](https://developers.openai.com/api/docs/guides/text-to-speech)
uses Realtime for this model.
Verified cache hits reuse the exact completed source/voice identity without a
global scan. Admission, prepared media, retention and unknown outcomes remain
bounded as described below. Saved Live voices keep their own compatible WAV
transport and history; do not silently replace them with this default.

## Gemini, by changing the route

`"provider": "gemini-tts"` with `gemini-3.8-flash-tts` or
`gemini-3.8-flash-lite-tts` gives the same PCM16 stream, cache and receipts.
Point `speech.binding` at that route file and, to use it unless the person chooses
otherwise, set `voice_services_default="current"` and leave out
`voice_services_only`. `speech_openai` stays an OpenAI route: the page offers it as
"OpenAI only", so another provider is refused there. To go back, restore the values.
Its price doubles on 1 January 2027 and is then close to `gpt-realtime-2.1-mini`.
`instruction` becomes the reading style.

A finished clip is transcribed the same way: `"provider": "gemini"`,
`"model": "gemini-transcribe-1"` in the `interaction_asr.py` binding, instead of
`openai` and `gpt-transcribe`. Both accept `languages`, such as `["es", "en"]`.
What was measured is in [voice models](interaction-voice-models.md).

## Historical provider formats — retained recovery only

The following examples explain existing private bindings, completed media and
cache identities. They are not a current setup workflow. Do not fund, enroll or
reactivate a historical provider during OpenAI-only receiving maintenance.


Create a private route JSON file, mode `0600`, using absolute local paths:

```json
{
  "schema": "telecodex.speech-route/v1",
  "provider": "nvidia-magpie",
  "cache_root": "/absolute/private/speech-cache",
  "env_file": "/absolute/private/provider.env",
  "voice": "Magpie-Multilingual.ES-US.Isabela",
  "language": "es-US",
  "timeout_seconds": 45
}
```

The environment file must also be an owner-only regular file. Only its
`NVIDIA_API_KEY` value is parsed; dotenv contents are never executed. The default
endpoint is the published Magpie REST synthesis endpoint. An optional endpoint
override is owner configuration; HTTPS is required except for loopback fixtures.
Redirects are disabled. No credential is accepted in CLI arguments, request JSON,
query strings or the cache identity.

For Qwen, select `provider: "qwen-tts"`, an explicit `model` such as
`qwen-audio-3.0-tts-plus`, and its compatible `voice` (for example
`longanlingxin`). Replace `env_file` with `credential_file`: the existing
owner-only plain-token file used by the selected Codex Qwen profile. Do not copy
the key into a new store. Set `endpoint` to that profile's provider base host plus
`/api/v1/services/audio/tts/SpeechSynthesizer`, without `/compatible-mode/v1`.
Keep Token Plan credentials paired with the Token Plan endpoint; this does not
change the language model or other sessions' providers.

Optional Qwen `instruction` (up to 500 characters), `rate` and `pitch` (0.5–2.0)
control delivery. Model, instruction and tuning are part of render identity.
Qwen returns a temporary object URL; HTTP URLs are upgraded to HTTPS on the same
validated host. The helper downloads it without an
Authorization header, accepts only Alibaba Cloud object hosts, disables redirects
and applies the same audio bounds and private retention. The URL is not persisted.
Qwen WAV is mono 16-bit PCM at 24,000 Hz; NVIDIA remains at 22,050 Hz.
After a complete bounded HTTP transfer, the exact known Qwen streaming WAV length
sentinels are replaced with actual lengths; ordinary truncated WAVs remain invalid.

Custom voices are not local checkpoint imports. Voice Lab may create a selected
reference recording; Qwen's cloud voice-enrollment API creates a model-bound voice
ID from that sample, where supported by the account and region. Cloud voice design
can alternatively use a description. Enrollment availability is separate from a
successful Token Plan synthesis call. See the maintained
[voice cloning guide](https://www.alibabacloud.com/help/en/model-studio/voice-cloning-user-guide)
and [voice design guide](https://www.alibabacloud.com/help/en/model-studio/voice-design-user-guide).

Run the helper with `--binding /absolute/private/route.json` and one JSON object
on stdin:

```json
{"scope":"opaque-authorized-receiving-scope","text":"The exact selected text."}
```

With `--part` the text is a whole one (at most 4 MiB with its envelope) and comes
with an `offset` in characters. The helper reads one part from there, and its
output says where the next one begins (`next_offset`, `null` after the last).

The input is bounded to 32 KiB and 1,800 text characters. The output is one small
JSON object containing the private audio path, text/audio hashes, render identity,
format and cache status. It always reports `playback: "not_observed"`.
The receiving caller must enforce a total process-group deadline and bounded
stdout. `timeout_seconds` bounds individual HTTP socket operations, not total
wall time. Cancellation kills only this owned renderer; it does not cancel native
work, another device or previously published text.

## Retained outcomes

The owner-only cache key includes receiving scope, exact text, provider endpoint,
voice, language and format. A per-render lock prevents concurrent requests for
the same identity. An intent is atomically persisted and fsynced before the
external request. Complete mono 16-bit PCM WAV at the provider's supported rate is bounded to 8 MiB
and 120 seconds, validated before publication, then retained with a hash.

A completed render is checked again on reuse, including after process restart.
An interrupted intent, rejected request, uncertain transfer, corrupt artifact or
orphaned audio is retained without automatic resynthesis. A renderer crash after
provider acceptance cannot prove that repeating the request would be safe. Only a
`local-command` voice, which asks nobody outside, is made again when it is asked
for again. A
future explicit recovery operation must show that uncertainty rather than
silently bypass it with a new identity. Provider error payloads and credentials
are not reflected in errors. Cache state stores text hashes; audio still carries
the spoken content and must retain the original audience's access policy.

Synthesis receipts do not establish a playback lease, client acknowledgment or
human hearing. Canonical receiving presentation owns progressive playback and
recovery below; Telegram delivery does not establish control over Telegram's
audio player.

## Qualification

`python3 -B tests/speech_render.py` uses actual private files, separate helper
processes and loopback HTTP. It tests concurrent deduplication, restart reuse,
process death after intent, redirects, rejected/truncated transfers, corrupt or
orphaned artifacts and input/response bounds. All provider voices, credentials
and responses are synthetic; the suite makes zero external provider/model calls.
Actual language quality, provider account access and human device playback need
their own receiving evidence.

## Authenticated receiving presentation

The existing owner-local socket provides read-only `presentation list
DELIVERY_CURSOR NATIVE_CURSOR` and `presentation part SOURCE REVISION OFFSET`
commands. The same verbs are available through `telecodex --control CONFIG`.
They neither start a native turn nor change a delivery receipt. The configured
integrating entry, its current native binding, owning allowed human and original
return route select sources. Worker results for other return conversations are
excluded. Entry commentary is excluded; final entry answers remain distinct from
worker declarations of coverage and completion.

The list returns up to eight sources of each kind in increasing retained sequence,
metadata/previews, separate continuation cursors, a binding identity and `more`.
Continue while `more`; reset both cursors if the binding changes. These cursors
advance through retained sources, not through acknowledgments or changes to old
sources. Reload earlier metadata when reviewing history. A part is at most 1,600
Unicode characters; follow `next_offset` to reconstruct the complete canonical
text without truncation. Sources carry the full text hash, audience/entry binding,
revision and relevance flags. An integrator answer does not declare a worker
request complete. A later amendment can make an unchanged worker text pending;
its revision changes without rewriting that text.

The existing signed Telegram dashboard session exposes:

- `GET /api/interaction?delivery=0&native=0` for the source list.
- `GET /api/interaction/part?source=...&revision=...&offset=0` for exact text.
- `POST /api/interaction/audio` with exactly `source`, `revision` and `offset`
  for private WAV. The existing CSRF header and exact request origin are required.

No browser-authored text, command, provider, path, human or destination is accepted
by the audio endpoint. Add optional receiving dashboard configuration to enable
synthesis:

```toml
[speech]
binding = "/absolute/private/speech-route.json"
timeout_seconds = 60
```

The listener must load the presentation commands before the dashboard can use
them. The dashboard's authority binding includes the selected interaction profile;
changes require requalification rather than silently adopting a different entry.
It checks the source before synthesis and again after synthesis, then rechecks the
live human grant immediately before returning audio. A changed source returns
409; revoked access returns no private audio. Complete generated audio remains
retained for an authorized later selection. Original text and native work are
independent of this request, its connection and its deadline.

Two owned renderers may run at once. Each has an overall deadline, bounded stdout
and process-group cleanup; child error output is discarded. The receiving caller
verifies the private artifact path, text/audio hashes, PCM format and route before
responding. Reconnection uses the same scope derived from entry/source/part and
therefore reuses a completed render. Response headers identify source, revision,
offset, next offset, audio hash and `not_observed` playback. Receiving these bytes
is not a playback, hearing, comprehension or worker-incorporation receipt.

The first spoken part of a worker result includes its controller-certified
session label, so an audio-only listener can distinguish concurrent results.
Later parts retain only their selected text. Canonical text, hashes and character
offsets remain unchanged; the renderer hashes the exact labeled spoken text in
its existing cache. Source revalidation includes the label, so changing it during
synthesis cannot return audio attributed to the old session.

`tests/presentation_io.py` checks the HTTP/auth boundary through an actual helper
process and private cache against a synthetic loopback speech provider, including
reconnect reuse and corrections/revocation during a held synthesis. Rust store
tests check canonical text reassembly, SQLite reopen, entry final/progress
separation and original owner/native/correction fences. These tests make no
external provider or native model calls and do not qualify a real Telegram device.

## Conversation reader and audio

The existing authenticated Sessions app has a Conversation view, also selected by
`?view=conversation` or the Telegram launch parameter `conversation`. These select
the view only; the same validated identity and live owner grant remain required.
The view reads canonical integrating replies separately from attributed worker
results, shows correction/coverage warnings and opens complete text in bounded
parts. It initially loads recent replies, retains older history on request and
reads new replies with independent forward cursors. Recent metadata refreshes do
not skip a backlog that is still being read forward. It adds no native work.

When the receiving speech binding is configured, Listen requests only the selected
source revision and part. The browser verifies the returned source, offset and
audio digest, then checks the source again before unmuting playback. Explicit
Play remains available when the browser requires another user gesture. Pause,
Stop audio, loss of connectivity and leaving the view affect playback only.
They never send native Stop, interrupt a worker or discard its original reply.
Hidden/deactivated views pause playback; return/reconnect refreshes sources without
automatically resuming audio. A stopped or replaced selection owns a generation
fence so late synthesis and stale source checks cannot control a newer selection.
During the last two seconds of ordinary buffered playback, the browser can
verify the next part if it has already received and checked the complete audio.
Automatic continuation uses that exact source check for up to 2.4 seconds after
it returns. First play, explicit resume and an expired check require a fresh
read. A changed source requires a new selection.

Complete audio remains in the private server cache for an authorized reconnect;
browser audio URLs are temporary and released on Stop/page exit. No browser
playback state is a durable hearing receipt. The same view supports original
[typed input](interaction-input.md) and finalized microphone clips through the
existing input journal; playback never creates either input on its own.

Pending native questions also support **Listen to question** when speech is
configured. The dashboard resolves `request:ID` through the existing owned
request-detail command, selecting its exact current revision. It reads the full
question and option descriptions in parts of at most 1,500 Unicode characters,
with a bounded session label on the first part. Approval requests and closed or
changed questions are excluded. This adapter reuses the same authenticated part,
synthesis, cache and playback paths; it does not add a native presentation verb.

After the final audio part ends, the browser checks that question again and
selects its exact reply reference for the existing composer and Talk button.
Stop, hidden views, question advancement and a later human focus selection prevent
that completion from replacing the current reply focus. Listening and selecting
focus submit no answer. A subsequent original text or finalized voice input uses
the existing native-question answer path; serving audio is no evidence that the
human heard or understood it. Browsers may still require an explicit Play gesture.

`node tests/conversation_ui.js` runs the shipped state machine against synthetic
DOM/network, including more than forty new replies, arrivals during metadata
refresh and a stale validation that fails after a newer selection. Browser
qualification uses an owned Chromium context with fictional identity, synthetic
loopback audio and muted speakers. It establishes rendering and media lifecycle
behavior, not physical audibility or real Telegram Android/iOS acceptance.

## Ephemeral audio retention

The text result is durable; synthesized WAV files are disposable. The owner route
accepts `audio_retention_seconds` (default3600, minimum300) and
`audio_cache_max_bytes` (default256MiB, maximum1GiB). Before a new generation,
rendering performs one inventory/prune/reservation pass under the existing
budget lock, without calling the provider. Protected payloads and active writers'
maximum sizes remain accounted. A verified cache hit checks only its own source,
private payload, format and digest, then refreshes last use; it cannot allocate
new audio and does not scan unrelated receipts. The buffered endpoint
authorizes before selecting the source and before delivering it. If the
cache-only lookup misses, it also obtains fresh authorization before
generation. Protected original storage and streaming keep their existing
pre-effect authorization. Age expiry is opportunistic on
new generation or explicit cleanup, not a scheduled wall-clock deletion. The
same cleanup can be explicitly run with:

```sh
python3 scripts/speech_render.py --binding /private/route.json --prune
```

Only verified completed audio is eligible. A five-minute grace and the existing
per-render lock protect immediate consumers. Oldest completed payloads are
removed when idle expiry or the byte budget requires it; small source hashes and
outcome state remain. An interrupted, uncertain, corrupt or orphaned render is
not treated as disposable successful audio. New provider requests reserve their
maximum possible payload before transmission; when protected audio/intents fill
the budget, speech fails without another provider call and canonical text remains
available.

A later authenticated playback request may synthesize a previously completed,
explicitly expired payload again. Cleanup never does that itself, never repeats
ASR or worker work, and never converts an uncertain synthesis into a new attempt.
This policy governs the speech cache; original capture/transcription media has its
own lifecycle and must not be deleted through this cache command.


### Uploaded capture disposal

The native receiver retires an uploaded `.voice/<capture UUID>` payload as soon
as it commits a nonempty transcript with the exact capture ID and audio hash;
closing the client does not defer this cleanup. Dashboard input status/history
reads and completed duplicate submissions finish interrupted cleanup.
Transcript text, capture identity, provenance and
routing remain in the native store. A delivery still pending after ASR does not
need the original audio. Cleanup errors never change the original input outcome
or retry transcription. Pending/unconfirmed ASR, mismatched bytes, links and
nonprivate files are retained. This applies to dashboard uploads only; companion
recordings, Telegram downloads and transcription preparation copies have separate
owners and are not recursively removed by this mechanism.

## Browser pacing and attention

The existing source/revision-fenced browser player owns one cancelable waiting
state, including silence when no audio element is active. Initial timing is
60 ms between verified buffered parts of an ordinary reply, 180 ms at other
chunk boundaries, 450 ms between replies and 1200 ms after a live question.
Provider, transfer and source-verification latency can extend these waits.
Question speech takes FIFO priority over queued ordinary replies without
interrupting a segment already playing. The question remains available in the
visible request area; its contextual reply reference is advisory. Ordinary
discussion does not become an answer merely because a question was spoken.

Capture, stop, pause, page leave, voice disable and source/generation changes
cancel the owned wait. In the standalone app, opted-in Voice intent survives
transient network errors and hidden/background playback where the browser allows
it. Explicit Pause/Voice off remains explicit; OS screen-lock continuation still
requires actual receiving acceptance.

Starting capture immediately pauses and mutes the current media element, keeping
its source, position and bounded owned stream. It does not clear queued worker
returns or cancel native jobs. Manual playback cannot start while capture is
active. If no newer reply takes its place, Resume uses that same element and
position without another synthesis. Useful new replies retain sequential priority;
the interrupted source stays visible with its Resume audio action.

Standalone clients retain at most24 binding-scoped source/revision/segment-offset
cursors in local storage, with no transcript or raw audio. This is client-reported
media progress, not proof of human hearing. A reload or replacement player resumes
from the last segment boundary, conservatively repeating the interrupted segment;
it does not invent word timing or transfer seconds onto a different render.
Explicit Resume reuses the existing canonical source validation and synthesis
identity. Changed/retired/correction-pending sources retire their cursor. No
browser cursor approves a native question, selects a work destination or triggers
automatic replay. Uncertain synthesis retains its existing non-retry behavior.
The optional original-scoped playback report below can provide the integrating
model with a frozen media position. Full semantic heard/remaining coordination
and continuous foreground dialogue remain #304/#303.

A failed TTS preparation can advance to the next independent queued reply after
a gap, without repeating the failed source; authorization failure suspends
playback. Old progress remains coalesced behind a current final result. No new
audio retention or provider is introduced by this player behavior.

`tests/conversation_ui.js` drives the shipped player with deterministic gap
timers and synthetic media/network: chunk/reply/question spacing, priority,
interruption during silence (including no active audio), stale source, TTS
failure/next reply and offline/reconnect behavior. Real browser playback and
subjective hearing remain distinct evidence classes in the v0.2 campaign.


## Original-scoped device playback reports

A native receiver advertising `can_report_playback` accepts optional `playback`
metadata on text/voice originals. The browser snapshots it before microphone
permission/capture or when submitting text: current source/revision, canonical
`segment_offset`, media `position_millis`, optional `duration_millis` and
`state` (`playing`, `paused`, `interrupted`). The same UUID retry and voice
transcript recovery retain these exact values. Source IDs/revisions, offsets,
times and states are bounded and validated before original retention; voice
headers have an additional2KiB bound. Older receivers do not receive the field.

This report is independent of explicit reply/question focus and visual context.
It cannot select a work destination, answer or approve a native question,
change hearing status, resume speech or cancel a job. A well-formed stale report
does not block a new human topic. Native input rendering and routed provenance
label it as untrusted device data, not human speech or proof of hearing. Only
scoped conversation readers can retrieve actual source text; the report grants
no additional access. Direct native question answers exclude this metadata.

The existing original JSON journal retains the report without a separate writer
or playback database. A changed report under an existing UUID is rejected rather
than replaying work. Keep a compatible native writer after new originals exist:
an older writer can ignore unknown optional JSON fields and lose them when
rewriting retained documents. Roll back presentation/feature use while preserving
that compatible native reader/writer and all original journals.


## On-demand interrupted-source inspection

The integrating controller's `playback_context` operation takes one retained
original's `input_ref` and an optional canonical character `offset`. It reads
that original's immutable device report, verifies the current entry/native
ownership, then reuses the exact-revision presentation or native-question reader.
It returns at most1600 canonical characters and `source_part.next_offset`; follow
that cursor only when the human's actual message needs the remaining text. No
source body is attached to every foreground turn, no extra model call is made,
and no second playback/transcript journal is created.

`availability` distinguishes `not_reported`, `current_source`,
`source_not_current` and `source_unconfirmed`. A failed lookup is unconfirmed,
not proof that a source disappeared. Changed, withdrawn, inaccessible or unknown
sources supply no replacement text. An unrelated new human topic remains valid.
Native-question offsets address the canonical question body, excluding the
cosmetic spoken session label. Other unsupported presentation kinds remain
unconfirmed rather than being resolved through a different audience.

This supplies semantic source material for interruption handling; it does not
establish a word-aligned heard/unsaid split. The report is a past client claim,
not current playback or proof that preceding words were heard. Manual seeking,
incomplete earlier playback and a smaller synthesized chunk are possible. Never
infer heard text by multiplying characters by the media-time fraction. Reading
selects no answer, destination, resumption or work cancellation. Full coordinated
heard/remaining attention and foreground latency qualification remain #304/#303.

## Markdown presentation and spoken projection

Conversation replies render standard Markdown locally using the vendored MIT
markdown-it browser bundle (version and upstream integrity in its SOURCE file).
Raw HTML is escaped, image syntax displays its label without fetching external
images, and links open with noopener/noreferrer. Formatting is a view: immutable
original text, revisions, hashes and source offsets remain unchanged.

Follow retains canonical source lengths and maps positions into rendered blocks;
within-block movement is approximate media progress, never word alignment.
Partial reads append canonical text before rerendering, so formatting does not
change pagination, audio validation or resumed segment offsets.

Both batch and streaming synthesis use the pinned Python Markdown parser to
read visible labels and code rather than delimiters or link destinations. An
unlabelled URL is spoken as “link” (or “enlace” for the selected Spanish route).
Literal code remains literal. Provider render identity distinguishes changed
spoken projections and original source hashes; returned canonical text digests
still authenticate the original, not the spoken projection. Plain text and its
edge whitespace retain the existing identity. Ordinary complete inline Markdown
constructs are kept together when choosing incremental segment boundaries.
The configured provider, voice, raw-media retention and native work are unchanged.

Install the maintained scripts/requirements-speech.lock alongside the renderer;
the dashboard lock includes it. No runtime CDN or extra model performs rendering.
Tests cover unsafe markup/URL rejection, no image fetch, source preservation,
batch/streaming provider payloads and immutable digests/cache behavior.


## Explicit OpenAI-only comparison profile

The optional `[speech_openai]` dashboard section uses the same `Speech` adapter,
canonical part checks, media retention and two-slot synthesis semaphore as the
ordinary `[speech]` route. Its private `binding` must select
`provider: "openai-realtime"`, model `gpt-realtime-2.1-mini` or
`gpt-realtime-2.1`, and an allowed Realtime voice (for example `cedar`). Use the
existing approved `credential_file`, `language: "es-AR"`, bounded timeout and
cache quotas; the same cache root shares accounting with the ordinary route.
`instruction` can specify Argentine/Río de la Plata pronunciation. This profile
retains a complete 24kHz mono PCM WAV. With `streaming_output=true`, the same
source-bound render emits verified PCM16 little-endian deltas before provider
completion, then a hashed terminal frame. It uses the identical render identity,
cache, durable intent and two synthesis slots as buffered reading; switching
transport cannot repeat an uncertain request. `word_timestamps` remains false.
It does not claim certified alignment or physical hearing.

The authenticated NDJSON route identifies this format with
`X-Audio-Encoding: pcm_s16le`; terminal format is mono24kHz. Canonical source,
revision and access are rechecked before every emitted frame. The existing
original-audio retention stores those exact PCM bytes with explicit format MIME;
it does not fabricate a WAV header for an unfinished capture.

Canonical Conversation accumulates each bounded PCM part through the same
authenticated stream. It checks sequence, format and terminal hash, then plays
one WAV through the browser media element. No user-agent heuristic chooses the
player. An authenticated continuation header can start one exact next part
during preparation, using the existing two synthesis slots. The same source
and revision stay attached to the player, and cancellation closes the reader
without retry. Delivery gaps can delay the start of a part, but cannot drain
it as it plays. Native live voice has its own playback path.
Saved GPT-Live voice readings keep their frozen nonstreaming route until their
own progressive adapter is qualified; enabling the default stream cannot
silently read a selected voice through the default voice. A progressive transport
request for that trusted saved choice returns its existing WAV before any
provider attempt; this is not a provider fallback or a retry after failure.

The renderer opens one Realtime socket, verifies `session.updated`, and creates
one out-of-band audio response with no tools, microphone input or conversation
mutation. The existing render intent records response ID, completion, usage,
first-PCM latency and generation/audio duration. Uncertain results never fall
back to another vendor or automatically repeat the provider call. Cached reads
are distinguishable from a new generation. Realtime instructions request exact
reading; actual wording/pronunciation still needs hearing acceptance.

The authenticated audio API accepts `speech_provider: "openai"` alongside the
canonical source/revision/offset. Missing or unsupported profiles refuse. A
client requires the matching `X-Speech-Provider` receipt. Conversation settings exposes
an explicit Conversation services choice only where both the speech route and
native `voice.transcription_profiles.openai` are configured. The default remains
the existing service. Selecting OpenAI also selects the existing GPT-Live +
CompAII Avatar mode when available; native Codex retains identity, memory and
work. This creates no peer API enrollment or provider/default switch.

Each ordinary recording freezes its transcription profile before microphone
permission. OpenAI recordings bypass legacy live previews and may use the separately configured
OpenAI captions route described below. They use the explicit
`/api/interaction/voice/openai` (or `/limited`) route for final interpretation.
Native `[voice.transcription_profiles.openai]` chooses a named command and
completed-only reader; the immutable original retains that name through
recovery. Its `interaction_asr.py` binding selects `provider: "openai"`,
`model: "gpt-transcribe"`, the approved absolute `key_file` and private
`cache_root`. Do not add a legacy helper, route or streaming cache to this
binding. It reuses Avatar's one-attempt OpenAI transcription/custody adapter,
converts at most120seconds in memory, and retains text/outcome under the existing
ASR quota. Original media, frozen destinations, replies and attachments stay on
the ordinary native path. Completed-only reads never start ASR.

Local recovery uses a v5 envelope for profiled recordings so older clients
refuse it instead of resending through their default ASR route. Keep the new
native reader/configuration when rolling back web assets: older strict native
readers cannot parse profiled originals. Do not roll back or delete originals to
clear that incompatibility.

Comparison records separate cold/cached generation, first provider PCM, complete
WAV delivery, browser playback and hearing. Realtime token usage is retained;
provider captions are not word timestamps. Current official pricing is at
<https://developers.openai.com/api/docs/pricing>; GPT-Live per-second sessions,
file transcription and Realtime synthesis are separate charges. A configured
route or fixture is not actual API access, organization credit attribution,
latency, device or quality acceptance. Source qualification does not establish
receiving deployment.


An owner may explicitly set dashboard `voice_services_default = "openai"`.
Then omitted audio API profile selects OpenAI, new clients initially select
OpenAI Conversation and GPT-Live + CompAII Avatar, and explicit `current` keeps
the previous speech route. Configure native `voice.default_transcription_profile
= "openai"` for new Telegram recordings, plus named
`previous` commands for the retained legacy route. New Conversation clients
freeze their selected default explicitly. Classic unprofiled client captures keep
the legacy route, including local recordings awaiting Send across an update;
they must not start another ASR call for a completed legacy interpretation.
Exact retries/recovery first retain an existing
original's profile; historical originals without one keep the legacy completed
reader. Changing a default never changes a captured original or repeats ASR.
The prior profile uses `/api/interaction/voice/previous` and recovery v5 too.
This explicit default selection requires owner receiving-profile requalification
for existing device grants, Alerts/menu and Traffic; retain their state through
the maintained same-human adoption route in interaction-companion.md. Receiver
configuration without API access is not authorization to enable peer billing.

The presentation capability flags describe the selected default engine. Explicit
previous-provider flags retain its streaming/preview availability. A client must
not infer progressive OpenAI WAV support from the previous engine configuration.


## OpenAI live text during Conversation recording

`gpt-live-transcribe` supplies text as microphone audio arrives. New prepared
captures commit that same live session once and retain its completed text; no
second file interpretation verifies or replaces it. This follows the official
[Realtime transcription guide](https://developers.openai.com/api/docs/guides/realtime-transcription).
Do not use committed-turn `gpt-transcribe` as a substitute for live captions.

Configure a separate optional `[streaming_transcription_openai]` with
`enabled=true`, `provider="openai"`, `mode="prepared"`, the existing approved
absolute `credential_file`, existing private transcription `cache_root`, and
`endpoint="wss://api.openai.com/v1/realtime?intent=transcription"`. Optional
`transcription_options` contains bounded `languages`, `keywords`, and `delay`
(`minimal`, `low`, `medium`, `high`, `xhigh`; default `low`). Use `es`, not an
unsupported regional language code, for Argentine Spanish input. No alternate
provider/fallback, native dialogue or turn detection is configured on this route.

The authenticated `/api/interaction/voice/openai/live` socket reuses the existing
Origin/actor/CSRF/binding checks, the exact interaction-only Home/device POST
allowlist, fresh authorization, voice maintenance fence,
two-capture capacity and120second audio/140second connection bounds. Admission
checks identity and CSRF once, then resolves the exact Conversation binding.
Provider readiness, interim previews and final receipt delivery retain their
fresh authorization checks. The socket streams
only to a transcription session with no assistant response/tools. Existing mono
16kHz preview PCM is deterministically resampled to24kHz across packet boundaries;
the new capture retains that exact16kHz PCM as its canonical WAV original.
Partials update the display only. Send commits the SAME transcription session;
its completed receipt supplies canonical text without a file-ASR call. Cancel
closes without work. Missing completion keeps audio held, without reconnect or
audio replay; once sent, the Gateway transcribes that sound as a file
([Transcribe again](interaction-v02.md#transcribe-again)). Historical `mode="captions"` captures keep
their frozen compressed/file route; never reinterpret old originals at rollout.

`openai_can_stream_transcribe` advertises this configured route independently of
previous-provider streaming. New clients freeze the selected route before
microphone permission; unsupported/older servers retain completed-only ASR.
Historical captions-only captures and their final file interpretation retained
separate provider usage; new live-only profiles make that call only where the session left no transcript.
Include both when comparing historical costs. Software tests, model access and synthetic streaming
measurements do not prove real microphone/accent/noise/hearing acceptance.


### Single live recognition

Configure `streaming_transcription_openai.mode="prepared"` and native profile
`openai-live` together. The profile invokes `scripts/interaction_asr.py` with a
private `telecodex.interaction-asr/v1` binding: `provider="live-result"`,
`models=["gpt-live-transcribe"]`, absolute `streaming_cache_root` matching the
WebSocket receipt store and a bounded `cache_root`. No key/helper/file recognizer
is accepted by this binding. `previous-live` uses the same reader with the exact
configured Qwen/Gemini model list and its existing prepared store. Keep existing
`openai` and `previous` commands unchanged for historical/file-only originals.
The four-profile limit is unchanged. Pin explicit transcriber labels; OpenAI's
model is retained as `live_model` in the helper receipt, never mislabeled as
Qwen/Gemini to fit an older native streaming-model enum.

New browser captures freeze their live-only profile before permission and retain
PCM WAV plus recovery v6 metadata. Complete/commit the existing stream once;
read its source/binding/model-checked result unchanged. Where the session left
none, the Gateway calls the file profile beside it once
([Transcribe again](interaction-v02.md#transcribe-again)); completed-only recovery
may read a later exact receipt but cannot start another recognition. Existing compressed/historical captures
retain their selected route. Never reinterpret those originals during rollout.

Synthetic qualification: `tests/single_live_voice_http_io.py NATIVE_BINARY`
exercises the actual native profile reader with the base file recognizer disabled,
exact text/provenance, retry identity and one immutable original. Browser and
shared Home/device tests cover route freezing and scoped admission. These do not
establish hearing or every public Avatar source-window path.

Avatar `/voice/recover` selects the retained original's profile and its exact
completed-only command. New unsubmitted native captures require the live reader.
Missing results or profiles keep audio held; the base file recognizer cannot
fill that gap. Historical completed results may be read without another provider
call. A live-only reader must still bind `provider="live-result"`, without
helper/key/file-provider settings.


### Selected workshop voice in Conversation

The actor's active saved workshop voice also selects OpenAI Conversation reading.
Each new source-linked audio request snapshots that revision, including delivery;
an in-flight reading and an existing Avatar connection keep their frozen choice.
New Avatar chats and new readings use the current selection. Explicit previous-
provider playback retains its selected provider; there is no automatic fallback.
The existing OpenAI reader cache, two speech slots and original-audio retention
are reused. Live read-aloud accepts the existing bounded canonical text (at most
1800 characters), with a 120-second/8MiB ceiling. Studio auditions retain their
40-word/30-second bounds. No browser-authored text or voice route is accepted.

Header compaction on scroll is disabled by default during the interface redesign;
the retained opt-in implementation is not selected by Conversation.

Desktop wheel events over the surrounding page scroll the visible Conversation
chat. Events inside the chat keep native scrolling; other scrollable panels,
editors, open modal dialogs and modified zoom/horizontal gestures keep ownership.
The relay is removed on Conversation teardown and never compacts the header.

Live emits zero PCM even after a passage has finished. Both auditions and reading
retain received chunks in order, but digital-silence frames do not reset the
existing one-second quiet interval after the exact passage transcript matches.
Final provider closure and usage are still required; there is no retry or audio
regeneration to repair an unknown outcome.


### Header audio feedback

Conversation mounts the existing bounded SVG envelope behind its header content.
Copper measures current input PCM; accent/cyan measures decoded output. Both use
40 scalar history points per track and update at most10times per second. The
ordinary live-caption path observes its existing PCM buffer synchronously; it
opens no second microphone/recognizer and copies no audio. Plain MediaRecorder
fallback without measured PCM does not invent an input waveform. Existing
playback observation and public/native Avatar meters supply the other paths.
Stop/quiet clears tracks immediately; hidden pages and reduced motion clear/hide
the feedback. Optional rendering/observer failures cannot interrupt capture,
original retention, captioning, playback, source identity or explicit Stop.
The selected header background stays in place rather than changing with pose.


## Bounded lookahead for saved Live reading voices

Saved studio voices use the existing GPT-Live read-aloud route; the unselected
Realtime reader is a different generation path. A voice ID alone is not a latency
measurement. Keep the selected profile/delivery and source-bound render cache;
do not silently substitute a faster model or replay an uncertain render.

For finalized-WAV Live reading, use ordinary240-character canonical parts at all
offsets (links/code retain their existing atomic boundary preference). The audio
response can certify `X-Presentation-Lookahead-Offset` from the same canonical
window. It is an exact later offset, not browser-selected text or a new grant.
No second boundary is advertised for questions or progressive streaming.

The Conversation player owns at most two future WAV preparations while one part
plays. They share the existing two synthesis slots and cache/retention bounds;
future memory is at most16MiB (two8MiB parts), plus the existing current audio.
Promoting a prepared part transfers its exact already-owned successor and fills
only the newly free slot. Stop, Skip, source replacement and ordinary teardown
cancel both future preparations. Failed/unknown preparations are retained, not
reissued automatically. Provisional live-prefix and progressive-player behavior
keep their existing single-ahead contract and canonical continuity checks.

Two preparations can hide near-playback-speed generation behind current playback;
this is not a promise of zero gaps under provider/network delay. Compare startup,
first PCM, generation and audio duration with the same synthetic passage before
calling a particular voice slow. Real playback fluency, chosen delivery and human
hearing are separate acceptance from source/HTTP/queue fixtures.

## Editing a live dictation draft

Prepared dictation reads the recognizer continuously while authorizing the
next browser update. Each partial is a complete transcript snapshot. A newer
snapshot can replace one still waiting to be displayed. The final transcript
supersedes outstanding previews and gets a fresh access and binding check
before the exact WAV-linked receipt is stored. Audio input, receipt identity
and the manual Send action are unchanged.


Touching or typing in an editable live-caption composer pauses its current PCM
capture and visible countdown. **Continue listening** resumes the same recorder
and recognition socket, puts the cursor at the end and appends subsequent words
after the human-owned text. No second recognition or replacement call is opened.
Pause alone leaves the ordinary original-audio submission unchanged.

Once the human edits, Send uses the existing text-with-files input route: exact
human text, frozen reply/image/file context, original recording and separately
labeled automatic transcript (or explicitly unverified live preview). The audio
is not also submitted as another instruction, and manual edits never become a
claimed automatic transcript. Two existing file slots are reserved for these
originals; editing is offered only with file access and sufficient reserved
attachment capacity. An edited draft follows ordinary text-reply semantics; it
never runs automatic audio-answer matching. Explicit reply context is preserved. Existing
eight-file/20MiB-per-file/40MiB-total and32KiB text limits remain.

The visible counter stops while editing; the original120second physical deadline
still runs and ends in retained review, never automatic submission. Continue is
foreground-only and never renews capture/provider limits. Worklet pause drops
incoming samples while preserving and flushing all accepted pre-pause PCM; Stop
can flush while paused without resuming the microphone. Explicit lifecycle close
retains an edited original for review; physical browser/OS persistence is separate.

Recovery envelope v7 freezes the edited draft, original/automatic text references,
identities and hashes before network effects. Legacy readers must refuse v7;
rollback must retain a compatible reader until those originals settle. Existing
records are not migrated. Combined edited metadata is capped at256KiB alongside
the existing shared20MiB acoustic/128-record bounds. Attachment failures, changed
binding and unknown input results retain the same original; Check delivery is a
read and does not assert acceptance or replay an uncertain submission.

## OpenAI-only receiving retirement

`voice_services_default="openai"` chooses a default; it does not by itself retire
older routes. Set `voice_services_only="openai"` with that same default and the
qualified `[speech_openai]` route to restrict new Conversation speech. The base
adapter then uses that explicit OpenAI binding, legacy profile requests refuse
before an attempt, the previous-services selector is hidden, and legacy live
transcription/dialogue installation returns disabled before reading a key.
Retained historical settings/files are not provider fallback authority. During
receiving installation, also disable the legacy transcription section and point
the base `[speech]` configuration at the canonical OpenAI route so a compatible
software rollback cannot reactivate the retired vendor. Enable PCM streaming
only with its qualified server/browser package.

Retired legacy file-capture compatibility uses the existing ASR adapter's optional
hot `completed_only:true` receiving binding field (legacy helper bindings only). It has the same restricting effect
as `--completed-only`, preserving the original cache identity and exact completed
text. Missing/uncertain results stay held with their original recording; the
retired helper is never probed or called. Install that compatible reader before
selecting the policy, preserve the legacy binding/key/recordings, and keep new
captures on the separately qualified OpenAI profile. Completed-only live-result
readers already have no recognizer or fallback; preserving old model names in
those retained receipts does not activate a provider. Do not clear uncertain
attempts or rewrite old source IDs to hide incomplete recognition.

`tests/conversation_pcm_browser.py` exercises the real canonical shell with a
ten-part batch of short and long Spanish source parts and varied PCM delivery
delays. It checks exact offsets and nonzero browser output, reports the first
request-to-output time and p95 for intra-part elapsed time and inter-part gaps,
and checks the continuation is requested before the current part ends. This
qualifies browser continuity under controlled transport. Provider output may
already contain pauses, and the fixture cannot verify physical hearing. `tests/pcm_speech_browser.py` separately covers
pause silence, resume, cancellation, prepared-player bounds and exact-byte WAV
recovery. Neither fixture opens a microphone or calls a provider.


For buffered WAV, an exact successor may start preparing as soon as the
authorized response headers identify its boundary. The current WAV still
completes digest and canonical-source verification before playback. The
existing second-lookahead limit and pause/Stop ownership apply.


For operational rollback of progressive playback, keep the new compatible
server/ASR policy/fence and set both canonical speech sections'
`streaming_output=false`. The same OpenAI renderer/cache then supplies its WAV;
no account/voice switch or new original identity is implied. Retain the previous
software selector for recovery, but do not blindly restore a package that cannot
read the selected retirement policy or re-enable a former provider. The hot flag
is deliberately rejected on explicit OpenAI/live-result bindings: OpenAI's
receipt namespace includes exact binding/helper bytes, and retirement must not
fork an original's identity. Existing completed-only CLI readers remain the
compatible way to retire legacy static helper commands on another receiver.


Receipt growth is bounded independently of disposable audio. Each receiving
route may set `audio_cache_max_entries` (1..32768, default32768); a new source
identity must reserve a directory under the same budget lock before any receipt,
lock file or provider attempt. Each speech state is bounded to32KiB, matching its
existing reader. Full capacity refuses new identities without creating empty
per-source directories or replaying old ones; verified cache reads and retained
uncertain outcomes remain usable. Completed/unknown receipts are never silently
deleted to regain capacity. For newly enabled child readers,4096entries bounds
receipt payloads to128MiB plus bounded directory/lock overhead, separately from
the64MiB disposable audio budget. Existing irreplaceable receipts remain protected
when changing a limit; measured receiving occupancy must be recorded.

The byte inventory opens speech receipts for potential audio payloads and
active renders. It uses each existing render lock to confirm inactivity before
skipping receipt-only jobs. Completed WAV and MP3 payloads, active reservations
and uncertain effects keep their existing accounting and ownership checks.

## A new voice, with the one of always behind it

`scripts/speech_first.py CONFIG` is a command for a `local-command` route. It gives the request to `first` and, if
that one fails, takes more than `seconds` or gives what the route would refuse (the same check, within the same 8 MiB),
to `then`; the person hears one of them. Each time that the first one
did not read is a line of `journal`, with why and without the words. `timeout_seconds` of the route has to be enough
for both, and `digest_files` names CONFIG and the programs of the two. With what was tried and failed the cache keeps
the sound of the second one: after repairing the first, change CONFIG or the route, and it is another voice for it.
