# Committed voice input

During live dictation, a connection loss on the read-only owner binding check
gets up to two fresh reads after 150 ms and 350 ms. A changed binding or refused
access ends the preview. The retry keeps the same recognizer and capture; it
does not replay audio or submit a message.


Voice preparation is opt-in on the selected human's integrating entry. A finalized
Telegram voice clip is transcribed before entering a native turn or selecting a
worker. Text controls and other topics continue while ASR runs. This is the first
input adapter for #118. The [canonical Mini App microphone](interaction-input.md)
uses the same transcriber with a one-button recording flow, while the separate
[speech player](interaction-speech.md) renders selected retained replies. Accessible
realtime comparison and receiving device/human acceptance remain separate work.

Browser voice messages request a best-effort foreground screen wake lock during
recording, releasing it when recording ends or the page becomes hidden. Unsupported
or denied requests do not prevent recording. This does not guarantee mobile OS
background capture. Pagehide/native background stops capture and finalizes the
same original into existing local recovery for explicit review; it must not erase
an ordinary unedited message or automatically restart capture/send it. Repeated
background events during finalization/review preserve the original identity,
attachments and edited draft. A later explicit Send uses that recovered original.
The existing 120-second/20-MiB capture limits still apply. A duration-limit cut
is distinct from an observed screen-lock interruption; qualify actual phone
preservation separately from synthetic browser lifecycle tests.

```toml
[voice]
transcription_command = ["/absolute/python3", "/absolute/transcribe-file.py"]
transcriber_label = "selected-provider/model"
timeout_seconds = 60
```

The existing `[interaction]` profile must be selected. The transcriber is trusted
owner configuration, never model-authored argv. It receives the exact local audio
path as its final argument and must exit successfully with bounded JSON containing
`{"text":"the completed transcript"}`. An explicitly partial (`final:false` or `partial:true`) result is rejected.
Additional provider metadata is ignored.
A file-transcription adapter emits one final result, not streaming ASR fragments.
Use environment/private-file credentials, never tokens in arguments. The existing
configured `audio-transcription` foreground helper can satisfy this contract;
its route, credentials and response cache remain receiving-local. Label the
configured adapter accurately; its label is not verified provider attestation.

FFmpeg must be available on PATH. Preparation accepts one voice clip without a
caption or mixed media, up to 20 MiB (enforced during transfer) and 120 seconds decoded mono audio. It rejects
digital silence before invoking ASR. This is a digital-silence check, not proof
that noise is speech or that words were heard correctly. The external command has
a 1–120 second deadline and 64 KiB output bound. At most two preparations run;
excess inputs remain retained without automatic transcription/dispatch.

The bridge owns each preparation process group; timeout, failure or cancellation
cleans that group only. Explicit listener restart cancels and drains preparations
before its hard process exit. This never interrupts a native worker or controls another
device. Preparing input does not block the entry dispatcher. Native work starts
only after the immutable transcript commit and the existing routing/admission
checks. Audio bypasses the general slash-command dispatcher; existing routing,
status and explicitly scoped controls retain their existing admission path. A
voice-scoped interruption selects only the owned execution captured when the clip
arrived; it cannot cancel a newer execution or withdraw its dependencies.

Original ingress JSON and the retained audio stay separate from machine-derived
text. The canonical source includes the media hash, original file reference,
configured adapter label, commit timestamp, measured clip duration and preparation
wall times. Routed packets and the integrator's original-input lookup identify
that transcription explicitly; it is not fabricated written human speech.
An automatic transcript excerpt is shown in the originating conversation. Exact
native admission and worker incorporation remain separate evidence.

Later text/voice corrections retain their original ingress order even if ASR
finishes late. A changed owner, entry native binding or Stop epoch prevents late
preparation from admitting work. Queue, steer and native-submit boundaries recheck
that authority after asynchronous waits; a first voice may atomically establish
its own new native binding and carry other pending clips from that same entry
generation. Human clear/rebind still retires them. Original voice records survive live-session deletion
without becoming eligible for a replacement session. A restart retains interrupted preparation and
uncertain ingress without rerunning transcription or replaying a native prompt.
Playback interruption and selected worker cancellation remain separate concerns;
this input adapter does not claim to stop Telegram client audio playback.

Qualification uses real SQLite transactions, actual bounded subprocesses and
FFmpeg decoding with synthetic HTTP/native peers. Generated tones/silence and
scripted ASR are fixtures, not speech-recognition or live Telegram evidence. Actual
Spanish/noise/hearing, accessible realtime comparison, TTS/playback/reconnect and
one-button acceptance remain #118 and the linked Integrators tasks. The entire
parent remains AlterMundi/daimon-matrix#313.

The separate [speech rendering component](interaction-speech.md) provides a
durable exact-text provider adapter. The canonical conversation player renders selected retained replies through that adapter.


## Disposable interaction preparation

`scripts/interaction_asr.py --binding /private/adapter.json AUDIO` wraps the
existing owner-selected foreground voice-note helper with durable final text
and isolated disposable preparation. It does not change provider, model,
transcription behavior, the original input API or the supplied recording.

```json
{
  "schema": "telecodex.interaction-asr/v1",
  "helper": "/absolute/voice_note.py",
  "route_binding": "/private/audio-transcription-route.json",
  "cache_root": "/private/interaction-asr-cache",
  "max_cache_bytes": 134217728
}
```

The final transcript and its helper result survive before verified manifest-listed
source/chunk copies are removed. A later exact audio/route/helper lookup returns
that final text without calling the helper again. For the providers the adapter
reads itself, the identity carries a fixed recognition id (`RECOGNITION`), which
changes only when recognition does: an edit of the script hides no result. In every
mode a verified completed text (result, mirror, late streaming receipt) is looked
for before an unknown outcome is reported or called again, and the record of that
outcome is kept. An unknown outcome is called once
more only under `DAIMON_VOICE_NEW_ATTEMPT=1`, set by the Gateway for a new
transcription the person asked for; a failed run answers a fixed `cause` and
`provider_called`, which is `false` only when this run called nobody and no earlier
or parallel one it knows of may have called; in a new attempt that the person asked
for, it is of that attempt alone. Cleanup interrupted after the
completed receipt can finish on the same lookup. Changed bytes, unsafe paths and
unconfirmed operations cannot become disposable audio or automatic provider
retries. The adapter does not recursively clear the generic transcription cache
or unrelated notes, interviews and recordings.

A private per-job lock and shared capacity reservation precede helper execution.
The default cache budget is 128 MiB and each pending/uncertain helper preparation
reserves 32 MiB, covering the existing 20 MiB source limit and bounded prepared PCM.
An explicit OpenAI (or live-result) job writes no media into its job directory, so
its pending or uncertain state costs only its retained bytes: an unknown provider
outcome stays retained without replay, but it no longer holds a full job's
capacity and cannot exhaust the budget for later originals. Full
protected storage refuses new ASR while ordinary text remains available. The
native caller retains its process-group deadline and owns original-capture
retirement after native transcript commit. Selecting this adapter is an explicit
owner configuration change; merely installing it does not alter the live route.


After Telegram voice text/provenance commits, the listener removes its exact
private downloaded copy in a separate bounded cleanup task. It preserves the
original ingress/file identity and transcript; no routing or work completion
is claimed by deletion. Unconfirmed transcription never enters this cleanup.
Changed, nonprivate or linked payloads are preserved, and cleanup failure cannot
repeat ASR or prevent delivery of a committed input. Telegram's own original
message/audio remains governed by Telegram rather than this local storage policy.

Unresolved browser/companion uploads share a 256 MiB / 128-file receiving limit. A private
filesystem lock serializes admission across web processes, counting protected and
interrupted files before retaining a new original. Exact retained retries need no
additional copy even when full. Capacity never expires or removes uncertain input;
new audio is refused while text remains available. A clip whose words are stored
leaves when they are committed. One that was left then goes when its status is read
or the entry is listed; when the store is busy, a later read does it. One
[held for an archive](scoped-original-audio.md) also needs its matching receipt. A
clip without words stays until it is transcribed again.

Telegram integrating-entry recordings use a separate private receiving directory
with the same 256 MiB / 128-file limit. Admission reserves the maximum 20 MiB
download while holding a filesystem lock only through media publication, releasing
it before STT. Completed transcript commit removes that exact file. Failed or
uncertain clips remain counted, including interrupted temporary files. Nothing
reads them again and Telegram keeps the original, so the oldest of more than an
hour make room for a new one; new voice is refused before download only when
newer ones fill the store. General conversation
attachments and historical inbox recordings are outside this directory.

The optional `interaction_asr.py --retention-receipt` flag adds
`preparation_audio_deleted` to the existing `{text,final}` response. It reports
successful verified retirement of this adapter's preparation files independently
of final text availability; cleanup failure returns false while preserving the
completed text receipt for exact recovery without a new provider call. The
caller's original input and upstream provider retention are outside that scope.
Without the flag the established response shape is unchanged.

### Composer transcription preview

The ordinary microphone can show provisional words from its existing streaming
recognizer directly in the composer. This remains one audio message: the preview
is read-only while recording and is never posted as an additional text input or
used to invoke a second recognizer. The prior typed draft and selection return
when recording ends or is discarded. Late captions cannot overwrite another
capture, binding or a newer draft. Status and recovery details remain in the
existing compact notice popover. A source without streaming captions leaves the
typed draft in place. Continuous Avatar keeps its own caption presentation.

A selected message reference occupies a separate composer row above the writing
field; attachment, microphone and Send controls stay below it. The existing
synthetic Chromium fixture supports `QUALIFICATION_HUD=1 QUALIFICATION_REPLY=1`
with a fresh bounded `QUALIFICATION_OUTPUT` directory to verify narrow,
keyboard-sized and desktop layouts, preserved drafts and exact reply references.
These checks open no provider or native session and do not establish physical
phone stability or hearing acceptance.

## Retained ordinary Conversation failure diagnostics

Ordinary file-backed voice preparation retains one fixed `voice_failure` in the
existing original input document. It records the earliest observed stage, whether
listener shutdown interrupted preparation, and whether the command was restricted
to reading an already-completed transcript. The vocabulary distinguishes source
read/validation, decode/signal checks, the configured transcriber command, final
transcript validation/commit and native admission. A command-stage failure is not
proof that a provider accepted a request; existing provider intent/result receipts
remain authoritative.

The first diagnostic is retained across restart and completed-result recovery. A
new transcription the person asks for ([Transcribe again](interaction-v02.md#transcribe-again))
moves it to the audit log and records its own. Beside it, `voice_failure_cause`
holds the command's exit status and a fixed class, also given in `voice_again`.
It never overwrites the original bytes, digest, transcript, native outcome, owner
or phase uncertainty. Its size is bounded by fixed enums and two booleans in one
existing row; no separate log, queue or growing error history is introduced. No
database migration is needed. Older input documents omit it, and older ordinary
input readers ignore the additional root field. Keep the current native reader
with a web rollback; do not restore databases.

Only the existing authorized input trace exposes the diagnostic. Normal input
responses continue to show useful product states; arbitrary errors, stderr,
provider payloads, paths and transcript text are not copied into diagnostics.
No failure starts ASR, resends an original or retries native work. Historical
failures without this observation stay unexplained. Telegram normalization and
forwarded-speaker provenance in #817 remain separate unfinished work; this change
does not retroactively diagnose the reported phone or forwarded-audio failures.

## A command that cannot begin

`not_started` is the class of a command that lacks what it needs on its host: a
module, a program or a binding it can read. The adapter answers it as `cause`; a
program that cannot be started, and a command that ends with an error and no output
at all, are the same class. So a transcription command that began must answer in
JSON also when it fails.

Only when no provider was called for sure (`"provider_called": false`, or no program to
start) is it tried again by itself: three more times, after 3, 10 and 30 seconds.
Any other failure is as before, and only the person asks for it again. What is
waiting when the process stops is not taken up again by itself. The log has each
try; the stored cause, the person's client and the daimon have the last one.

Every later clip fails the same way, so the Gateway and the entries of the core that
share its flag store say there that the command is broken, and one of them raises one
alert (`voice_transcription`) for all: the first that looks, of the Gateway, where it
has a service of alerts, and the entry of the general conversation. It ends when a
clip is written down. Beings on one host each have their own.

## Checking an installation

```sh
python3 scripts/voice_check.py CONFIG   # an entry's JSON or a Gateway's TOML
```

An installer runs this, as the user and with the `PATH` of the service, before it
calls a voice installation good. It refuses a transcription binding without
`languages` (`["es"]`: without it a real voice note came back with no words), and
then has the configured command write down a short clip of a synthetic voice, kept beside it.
That is one real call of the provider. It exits 0 only if words came back.

## Ordinary Avatar feedback

Avatar shows short product states (listening, processing, saving, sent) and a
useful recording-review action. Capture/analysis lag and handoff stages remain in
the existing technical timing inspector instead of appearing as warning prose in
the ordinary voice view. The Reconnect control does not describe diagnostic
storage; its existing connection/recovery action still runs unchanged. Keep
transcripts, stale-phrase fences, actual recovery warnings, Stop, For You and
reconnect readiness intact. Detector progress alone must not claim that the
microphone is active; that readiness comes from the current engine state. This presentation correction does not establish a
phone startup diagnosis or sustained voice/hearing acceptance.
