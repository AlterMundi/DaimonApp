# DaimonApp — full roadmap and continuous-voice delivery plan

This is the maintained product roadmap, not a claim that the later stages are
implemented. Human selection, 2026-10-26: move from the accepted single-chat base
to genuinely continuous voice, responsive foreground dialogue and the necessary
parallel-work attention coordination as one coherent delivery.

## The native DaimonApp — 30 December 2026

**The native DaimonApp and its Android APK are built now** (Nicolás, 30 December 2026:
«Avanzá con la app en Rust y su apk nativo android. Que quede genial! No escatimes
esfuerzos ni tokens. No tiene que ser igual a DaimonApp todo lo que te parezca que podes
mejorar mejoralo sin romper nada importante»). It is a Rust core where every action is a
command and an MCP tool, with one A2UI interface (#1788). The app and Android go on
together, beside the one client contract with the Gateway (#1787) and on what that contract
already serves. Continuous voice, iPhone and the move from the web come after. Each step
names what it reuses before it adds anything.

It does not copy the current app. What it may not break:

1. The conversations are the same ones, with their history, memory and identity. The app
   has no store of conversations of its own and writes by no other way: it is a client of
   the contract.
2. Nothing is lost, sent twice or sent to the wrong place, and author and audience stay as
   they are. Until the app authenticates the person, it sends only on an isolated
   installation.
3. Stop, pause and `/goal` stay in the person's hands, from the app.
4. One client (`crates/daimon-client`), each action once, one A2UI crate. What the contract
   does not serve yet is added to the contract.
5. What a person uses today in the web. The web stays, with repairs and what a mandatory
   catalogue row asks for, until the native app equals it in that. What is left out on
   purpose is told to Nicolás by name before the change. The web retires in the same change
   in which each person moves.
6. It holds no release, repair or move.

**Voice:** Ratios reads replies aloud by default via the generic `local-command` route,
with OpenAI kept as an explicit backup selectable in Settings and zero automatic fallback
(supersedes the 30 December 2026 OpenAI read-aloud default). Nicolás's exact direction on
31 December 2026:
- `2026-12-31 04:40 UTC`: «tiene sentido que dejes todo eso montado de manera que ya empiece a ser tu voz?? y la iremos mejorando con cada avance»
- `2026-12-31 04:46 UTC`: «no mantengamos openai como voz por defecto ni para conversación en vivo, que todo vaya por ratios. Que openai sea el backup»
- `2026-12-31 05:37 UTC`: «"escuchar con openai" que sea un setting en settings de la app, no?»
- `2026-12-31 05:41 UTC`: «no hace falta que diga profunda_octave en ningún lado. Puede decir Ratios la opción y OpenAI la otra»

Reading aloud and transcribing a clip change provider with their route file (#2118), and
the native app uses the same contract (`/api/gateway/v1/speech`). `#Rewrite` owns setting
`speech_default` explicitly on every installation and retiring the omitted-`speech_default`
legacy branch at activation. Trying Gemini as the voice is noted for later in #302, with no
date. Live voice conversation remains on OpenAI until continuous local voice is ready.

## One release for every Topic —25December2026

The Topics of the new core are updated together: one pointer names the release
that serves, and each Topic crosses to it by itself between two of its turns. No
Topic is left on another release by choice. One that cannot cross says why, and
goes on working. How: [One pointer](core-rewrite-entry.md#one-pointer).

## Current receiving —10November2026

The maintained [receiving cockpit](https://github.com/compaii/shared-resources/blob/main/docs/services/interaction-current.md)
and its resource record select the current seven receivers and exact component
qualification; dated records below do not select a rollback or another rollout.
Basic child Conversation admission and the School/Oca owner workspace/canonical
return authority have technical qualification. Family device/workshop/mission
journeys and sustained useful voice/hearing remain open; do not repeat admission
or fabricate a first child input to demonstrate them.

Phone Avatar startup and sustained stability remain the priority. The selected
WHITE artwork and deployed startup/reconnection correction do not prove physical
acceptance. Keep the existing pending phone trial, retained recordings and unknown
provider outcomes; no duplicate trial, replay or fallback follows this roadmap.
Prepared iOS source/SDK/simulator evidence remains separate from native capability
activation, signing/distribution and actual microphone/device/hearing acceptance.
The active goal contains only the remaining work while retaining the full original
scope; completed software checks never close its physical acceptance requirements.

## Retained receiving —8November2026

Shared Resources `interaction-current.md` selects the actual receiving record;
all earlier component checkpoints below retain their dates and limits. Original
three receivers now include the existing wardrobe's saved compact preview and
public GPT-Live output-level presentation/optional mechanical jaw. The selected
own WHITE45 version retains all previous dark/white versions. Its rest poses,
local motion, saved/reopened/Use and synthetic audio ownership checks passed;
this does not establish physical phone, artistic fit, phoneme alignment or hearing.
Other engine output-level integration remains separate, and voice choices stay
unchanged. Retained source/result continuity corrections have their exact
receiving evidence; full in-voice memory and repeated physical renewal remain open.

All four existing own basic Conversation entries have authenticated technical
qualification; family first-device/message acceptance and social admission are
distinct. School still needs actual retained mission/workspace/return authority.
No workshop/Drive/voice gate, reenrollment or fabricated child input is introduced.
The [current reading-return qualification](interaction-qualification.md#session-reading-position-across-detail-and-back-8november2026)
adds desktop/phone-width evidence for reading position, draft and prior pin,
including the selected Root composition. It changes no runtime. The full
original objective and all remaining stages stay active.

## Retained comparison receiving —7November2026

Shared Resources `interaction-current.md` and its named current record own the
actual selected composition. App732 retains the mounted public GPT-Live routes
on all three living receivers, preserving each pair's provider/Avatar choices;
software availability does not activate the disabled peer comparisons. Root's
real71second native-backend visit has confirmed terminal voice usage. Read-only
qualification now also matches two accepted native work roots to their three exact
acoustic sources, one provider-acknowledged canonical progress return, and a current
canonical final available after the voice visit closed. The existing episodic
curation/readback separately matches its genuine voice original. That historical
clip-input visit does not qualify the current live-window input path. These are
partial handoff/work-continuity facts, not in-voice memory lookup, audible final return,
repeated physical renewal, useful speech latency or phone/hearing acceptance.
See [the exact qualification scope](interaction-qualification.md#retained-real-voice-native-handoff--7november2026). Android0.8 adds native Beacon and has passed eight
actual API35 WebView/bridge/service/AudioTrack/focus instrumentation cases plus
private same-key publication;
human download/install remains unobserved. The full original goal remains open.

The dated component/preparation records below retain their original qualification
limits. Their former unmounted/access gaps are historical, and must not cause a
second provider enrollment, duplicate implementation or replay of an old trial.
Continue the missing real acceptance from the current receiving composition.

## Project name and pending Telegram separation —4November2026

For the current component split and retirement criteria, see the
[Telecodex retirement roadmap](interaction.md#telecodex-retirement-roadmap).

Nicolas selected **DaimonApp** for the project, repository and existing development
session formerly named Realtime. The app's visible/store name is **Daimon**.
The existing repository was renamed in place from `AlterMundi/telecodex` to
`AlterMundi/DaimonApp`, retaining its identity, history, issues and pull requests.
Existing executable/configuration names and receiving URLs are compatibility
surfaces; this naming change does not replace native state or deploy new clients.

Keep the already-owned #452 refactor on this roadmap: identify and separate the
shared backend/native execution, admission, journals and coordination used by
DaimonApp from Telegram polling, bot credentials, topics and presentation.
Telegram must remain an optional adapter, with the existing web/mobile app
working without it. Reuse the extraction already underway; do not create a
parallel backend or duplicate session/goal stores. Preserve public APIs and
receiving history, validate both Telegram-disabled app operation and the retained
Telegram adapter, and document the resulting maintained component boundaries.
Nicolas further clarifies that the existing **Telecodex development session stays
Telecodex** and owns Telegram-specific work; it is not renamed or retired by the
repository change. DaimonApp and Telecodex are intended to be independently
usable domains/clients that can interoperate through a common backend when
selected. Neither client should require the other. Talking with a daimon through
the app, including children's use, must not require a Telegram account, bot or
transport. Preserve both current access paths during this evolution. The common
backend owns shared native state/coordination through explicit contracts rather
than one frontend importing or depending on the other frontend's lifecycle.

This remaining refactor is explicitly **not the current priority or a new gate**
for the app or the Matrix/heartbeat work. Its implementation remains pending.

## Current provider priority —5November2026

The6November instruction-delivery controls still fail native frontend semantic
readback; one public instruction event was explicitly rejected on that native
route. A separate public GPT-Live WebRTC creation primitive is prepared with
owner instructions/Responses or explicit client delegation and no retries. It
is not mounted, selected or account-qualified. Continue authenticated durable
creation, original-media/history, sideband/backend and graceful-close integration
before its real public comparison; preserve665/Qwen as separate modes. Exact
controls, bounds and missing receiving work are recorded in the
[public transport boundary](interaction-gpt-live-practices.md#instruction-delivery-and-the-public-transport-boundary--6november2026).

The public path now also has durable owner-bound creation receipts and a trusted
sideband primitive: exact retries read the original answer across process loss,
uncertain calls do not silently create replacements, and provider finalization
does not complete native work. These remain unmounted components. Continue the
authenticated cross-mode lease, original capture/history and work/result/question
integration before account/model/device comparison; creation is not microphone
admission or successor readiness. See
[creation/sideband boundaries](interaction-gpt-live-practices.md#durable-public-creation-and-trusted-sideband--6november2026).

Historical659 qualification covers ordered native final sources and completion-before-close
carry, with a short source-backed availability notice followed by corrected recall
through three visits/two explicit reconnects. The same original receiver and
accepted source work were retained; no source/acknowledged-offer replay. See the
[native guide](interaction-native-codex-voice.md#completed-work-and-shortened-speech-excerpts)
for all negative cases, exact media/ASR evidence and limitations. Deployment truth
remains with the current receiving record; this is not full being-memory or phone
acceptance.

The current public GPT-Live guide documents provider-owned summarization and
engine replacement. Prefer that lifecycle instead of implementing an application
turn loop or an invented elapsed-audio pressure threshold. Native Codex remains a
distinct observed protocol; its public-GPT-Live limit/pressure parity and hidden
engine replacement are unproven. A bounded original-instruction
placement probe failed actual identity verification and was not selected;
selected663 keeps its qualified developer-initial brief. Schema acceptance alone
does not prove application. Native instruction/pressure/hidden-rotation parity
still needs evidence; do not add a custom summary/delegation loop or duplicate
briefs to conceal that gap. See the
[provider lifecycle decision](interaction-gpt-live-practices.md#provider-managed-lifecycle-and-durable-voice-instructions-6november2026).

The6November native lifecycle inspection separates the next requirement from
those manual reconnect tests. Retained numeric usage reports audio duration,
not observed context-token headroom. Native backend compaction is not physical
voice renewal; start/end mode instructions are context transitions, not checkpoint
execution. At that inspection the browser had no logical-visit/automatic-successor
state machine. The new candidate below adds reactive recovery inside the unchanged
600second admission; it does not yet qualify sustainable pressure-based renewal. Do not reinterpret several manual opens,
an audio-duration counter or a compaction ACK as the two required automatic
successor installations. See the
[native boundary findings](interaction-gpt-live-practices.md#native-lifecycle-boundary-inspection-6november2026).

The terminal-close candidate now retains the native lease through final work
reconciliation/control closure and terminal metadata commit. Its close response
separates native `confirmed` from `successor_ready`; failures never authorize an
automatic successor. Mounted delayed-cleanup/competing-start and failure tests
cover this barrier. Selected661 installed that preparation barrier without
changing the600s admission. The subsequent candidate below adds the logical
microphone lifecycle and qualifies two reactive automatic replacements. See the native guide's
[terminal close contract](interaction-native-codex-voice.md#terminal-close-and-successor-readiness).

The new development candidate implements one finite microphone admission across
bounded physical native generations, retaining exact successor reservation,
deadline/PCM owner/recorder and setup-gap originals. Actual native WebRTC now
qualifies useful corrected-label/code audio through two automatic replacements,
with one microphone admission and three hash-verified originals. The failed
predecessor had recognized speech but no audible reply; its cause remains unknown.
A distinct short recall follow-up continued from that source without replay.
Independent output ASR corroborates the three later answers, including the
anticipatory/repeated third answer. See the native guide's
[logical microphone lifecycle](interaction-native-codex-voice.md#logical-microphone-admission-and-automatic-recovery-candidate).
This is not yet receiving-selected. Requested Stop is not undone. Proactive
provider-pressure/semantic checkpoint/output-drain, natural useful turn behavior,
phone/hearing/concurrency/full-memory and the entire prior roadmap remain open.

Native Codex page-reload durability now retains bounded local audio fragments
before final original sealing. Recovered prefixes explicitly disclose a possibly
missing tail; only explicit saving against a closed capable visit is allowed.
Per-visit browser ownership and atomic exact-group transactions preserve live
capture across another page's review. See the native voice guide's abrupt-reload
section for measured loss/recovery, compatible rollback and remaining physical
phone/background acceptance. This is a web durability correction, not completion
of the ongoing device, full-memory or long-term workflow roadmap.

A distinct selected654 three-visit clarification now qualifies concise identity
after two explicit physical replacements, separately from653's misrecognized
compound question. It exposed casual session jargon in backing and speech.
The bounded context now distinguishes everyday work/voice controls from an
architecture question and avoids inferring task status from voice closure.
One integrated candidate follow-up speaks naturally; the generic first policy
failed despite confirmed context. Full identity/memory, general speech compliance,
phone/hearing and all prior roadmap requirements remain open; see the native guide.

Selected655 now has one actual native DMK identity-record read and useful spoken
recall after a manually started replacement using the original retained receiver,
binding and app history. No repeated memory call or second executor. Retain the
wrong-pool refusal, verifier operation-count mistake and different-binding/no-local-
history negative. The complete native voice guide distinguishes this selective
evidence from full being-memory, pagination/curation, cold-scope and device quality.

Briefv5 adds a distinct cold-scope qualification: a fresh app binding without
hydrated voice history recalls an already verified native result through one
native handoff, with zero repeated source/tool calls. It carries the human's
no-repeat condition and avoids interpreting an unclear name as implementation
terminology. Preserve the raw explicit-name verifier failure and whole-output
ASR mismatch; the exact retained speech window supports founder/date recall.
This is one qualified case, not completion of full being-memory or device quality.
See the native guide for closure, audio and selection limits.

Pending native work can now retain an exact native opaque cursor when observed
near admission. A successor reads that located task directly, preserving its
ID/final revision after newer turns push it outside the recent32turn window.
The bounded optional probe includes RPC lock admission in its deadline; it does
not interrupt current work or start a background scan. Native metadata, transport,
restart and mounted reconnect qualification cover the new path; new useful audio,
unlocated legacy work and full sustained/device acceptance remain open. Deployment
is separately recorded by the current receiving guide.

Nicolas2a453b61 closes this Qwen iteration and selects moving now to OpenAI
voice/GPT-Live. Unproven sustained phone/hearing/noise acceptance remains in
#301/#304/#609; it is not a gate for starting the comparison and is not silently
marked achieved. Keep Qwen available while the next provider is qualified.
Gemini remains deferred without balance. The existing ordinary integrating
provider/model, active work, original journals and diagnostic bounds stay intact.

First reuse the supported Codex/ChatGPT WebRTC route, before asking for an API
key. The18October #118 comparison actually decoded/transcribed corrected Spanish
voice through native login; today's loaded native metadata confirms ChatGPT/Pro
but is not a fresh voice entitlement test. The public GPT-Live WebRTC endpoint
requires project access; the existing Realtime adapter is a distinct protocol.
`clientManagedHandoffs` alone does not define native work ownership. Nicolas
1eb74b0e selects evaluating OpenAI/Codex native handoffs and managed Responses
first, without assuming our current custom architecture is better. Native backend
work may be the intended integration; measure its actual ownership/history/cost. Use the
[official-practice comparison](interaction-gpt-live-practices.md), preserve full
identity/memory/results/questions and existing integrating responsibility, and
redesign provider-specific transport when appropriate.

The default-off [public GPT-Live comparison](interaction-public-gpt-live.md)
now has mounted authenticated admission, WebRTC browser wiring, trusted event
retention, owner-bound transcript history presentation and exact-original recovery. Its synthetic mounted/browser checks do
not establish public project access or complete integrating identity/memory,
work/tools/questions, semantic renewal or sustained device acceptance. Native
Codex and current-provider modes stay available; development selection lives in
Under the hood. Keep those remaining obligations active.
Provider-stored continuation is an optional prepared path with explicit project
storage, trusted closed-source/configuration/task fences and flat predecessor
references. Synthetic repeated-fork fixtures do not establish real semantic
renewal, useful speech, memory/task parity or project eligibility.

Merged [#632](https://github.com/AlterMundi/DaimonApp/pull/632) now contains the
separate, default-off native Codex WebRTC application route and explicit engine
choice. Nicolas6ea37cd3 requires preserving Qwen/Gemini, frozen visit selection,
and no silent fallback or default replacement. Capture-only original recovery,
completed-source transcripts and existing native collector attachment are wired;
mounted API and synthetic Chromium journeys qualify those application boundaries.
Actual native application tests confirmed identity uptake, nonzero remote audio,
original receipts and a surviving backend capability result. They also exposed
lost inline corrections after reconnect. The candidate now restores a flat bounded
window via native `initialItems`, with source hashes and a separate durable
completeness barrier; incomplete histories reconcile from exact closed native
sources or stay in review. Repeated corrected-word recall now passed across later connections. An explicit
clarification returned the useful previous capability result through a completed
native handoff, in audio, without repeating its tool. Retain the silent visit and
misheard question as negative observations. The exact receiving-compatible native
composition also returned the corrected word and committed its original. These
are synthetic-media observations; sustained phone hearing and continuity beyond
the bounded restore window remain open.
See the [native mode contract](interaction-native-codex-voice.md). Initial receiving
activation632 exposed OpenAI as a separate choice in UI0976269baac7. Its compatible
native d35949a5 preserved44bindings/four active collectors/Core/goals; no voice
provider or capture was started during adoption. Existing provider defaults and
diagnostic/storage limits are unchanged.

Native follow-up637 now persists terminal voice tails in the backing history
without an extra backend inference in the actual test. Native compaction completed
and its replacement history retained the new fact, but startup-only voice recall
failed when app history was omitted. A distinct native-memory handoff returned
the fact correctly in audio without repeated tools. Keep recent app restore,
source-linked backing-memory retrieval and retained negative observations. The
4KiB native tail bound and durable coverage for longer inline-only visits remain
open under [301](https://github.com/AlterMundi/DaimonApp/issues/301#issuecomment-6656496340).
Owner briefv2 requests natural native-memory lookup instead of guessing. Current
UI/defaults/bounds remain unchanged; phone acceptance is still pending.

Source-backed native memory now uses an owner-scoped metadata index over complete
retained voice visits. The native backing conversation reads selected original
records through its existing tools instead of receiving the entire archive again.
Canonical native proof deduplicates the short location context across reconnects;
queued/lost-ACK writes are retained without retry, and observed compaction can
refresh confirmed context. Existing source/window/visit bounds remain, with
at most1MiB of bounded index metadata. Actual native tool reads returned the
oldest user and assistant sources in audio with originals retained, without
application transcript restoration. However the foreground also invented early
answers before correcting them from the source. Factual waiting remains an OPEN
interaction defect under [303](https://github.com/AlterMundi/DaimonApp/issues/303#issuecomment-6657695743),
including after explicit wait instructions. Neither source retrieval nor a
compaction/context acknowledgement completes sustainable or children-ready voice.

Follow-up: explicitly ground "previous voice visit" in the latest completed
source-bearing record. Empty reconnects leave that reference unchanged. Actual
native source selection followed the new reference, but ASR changed the requested
quantity and foreground waiting still failed. Acknowledgement-filler and BEM
experiments are not selected fixes. Keep #303 open for verified final-result
delivery, natural waiting and useful spoken answers.

The native role/channel follow-up qualifies a bounded two-visit case with the structured rolev3
and native commentary routing, preserving automatic handoffs and suppressing
acknowledgement filler. A real source read preceded the correct spoken result;
after confirmed physical replacement the same result was recalled without
re-executing its source command. Both original recordings, transcript barriers
and useful remote audio were retained. This improves the evidence beyond an ACK
or caption alone. A separate native compaction then retained the code in its
canonical replacement history; a fresh voice visit recalled it without repeating
tools, with its complete original and useful signal retained. This qualifies one
compaction/replacement case, not repeated sustainable renewal, late returns or
phone acceptance; the full #303 surface remains open. Reusable role guidance lives in the native voice guide and
its owner-rendered template, not only one conversation's instructions.

A further late-return case held one actual read-only tool reply across confirmed
voice replacement and released it once. The task survived; a new spoken status
request recovered the correct result with useful audio and all originals retained,
without another tool call. There was no unsolicited offer during12seconds before
that question. Automatic late-result attention therefore remains a concrete gap;
context delivery or task completion alone does not qualify it. Preserve native
handoff ownership and investigate the supported native speech/attention path,
without user-input replay or another manual delegation loop.

Avatar now exposes the existing For you panel and scoped pending count without
stopping voice or renewing its budget. Explicit request read-aloud waits for the
existing capture/peer closure barrier before ordinary speech is requested.
Explicit written-answer selection exits
through ordinary hold/flush, preserves the draft and binds the exact question
revision; reading/selection alone sends no answer. Shipped-shell synthetic
Chromium qualifies this combined pending-question/voice/recovery UI at desktop
and mobile widths. Actual native qualification now distinguishes regular RPC
questions from native async questions. The regular question survives replacement
and accepts one exact typed reply; spoken acknowledgement alone does not resolve
its RPC. Under ordinary Default settings, an async structured question survives
two visits and its spoken answer triggers actual native source work and the
correct spoken result. That earlier trial exposed missing pending metadata;
the selected implementation now projects native async questions into For you task cards
with source-linked ordinary input and explicit dismissal/retirement. Receiving649 delivery is verified on native9de7f956 (selected d359 plus the
five-file native delta), web54014f82/UI fca27fce9778. Composed native tests and
actual idle-scoped listener/collector/public-asset checks passed. Automatic
spoken-answer matching remains unqualified. A later actual mounted649 question/
card/two-voice-visit journey now qualifies correct source work after a spoken
choice, all original receipts and explicit agent retirement through existing
controls. A separate read-only mount verified completed full-card reading and
zero pending actions after retirement. A subsequent candidate places the task
procedure in the existing bounded backend context: an ordinary spoken correction
then used current native tools to retire exactly its obsolete question and gave
the correct source-derived answer. One canonical audit and a read-only zero-pending
UI observation agree; foreground instructions alone had left the card pending.
The backing-policy candidate is now selected as652 with unchanged native/Core/
provider/visit limits. A later actual selected652 full-view case stayed connected
for540seconds, preserved corrected Faro/nine after five minutes and two explicit
UI reconnects, and announced one native tool result held across replacement with
no repeated tool. All three closures/23original segments were verified; independent
output ASR recognized the corrected facts and result after both replacements.
The raw final verifier failed after input ASR changed the self-name question and
the caption split Faro; identity in that last case remains unproven. Immediate live
count transition and sustained physical-device/background/noise/full-memory
acceptance remain open. Do not
invent an RPC responder or enable experimental regular questions globally.
See the native voice guide for failed-control evidence, exact limits and verified
originals. This is synthetic-engine evidence, not phone/hearing acceptance;
production Core settings remain unchanged; native649 and its question UI are
selected without changing providers, voice limits or original retention.

The complete fullscreen controller had a separate inherited five-minute guard
that closed continuous Avatar before its configured600second capture budget.
Its continuous view guard now uses ten minutes; the old alternating view retains
five. The engine's existing limit and ordered leave/flush remain authoritative.
A deterministic view regression covers survival at five minutes and one bounded
close at ten, not phone/hearing acceptance. The sustained engine-only case below
did not mount this view and must not be read as full-view endurance evidence.

A sustained actual native case now covers540seconds, eight spoken questions,
two factual corrections, one canonical compaction and three explicit microphone
visits, with all original receipts/closure barriers and two independently
transcribed output clips. Identity and final corrected facts were preserved.
This is bounded digital continuity, not phone/noise/arbitrary-task acceptance.
A deterministic client clock regression additionally catches SDP time shifting
planned closure beyond the recorder deadline; the planned flush now starts from
capture's clock with a2second margin inside the unchanged600second visit bound.
No automatic microphone budget reset or provider default change is introduced.

The source-linked predecessor-offer follow-up now carries exact pending native
task references across visits, reads only a completed task's own final item and
waits for connected WebRTC before presenting it. Its retained intent prevents
uncertain speech replay. A three-visit actual case automatically announced the
late result, suppressed a repeat on the next connection and recalled the code
without another tool/backend task. All originals and transcript barriers survived.
Native delegation remains automatic; this is result presentation, not another
execution loop. Optional source/offer failures must not cut useful voice. The
native guide records the bounded source/frame/journal rules and failed controls;
arbitrary result/task kinds, long pressure/corrections/questions and phone/hearing
remain unfinished.

## Qwen iteration checkpoint —5November2026

PR608 is receiving-selected: oversized closed reconnect can obtain a source-bound
semantic checkpoint before voice opens. Actual Luna/Qwen correction-memory/PCM
qualification recovered after its first20second preflight was pending. This is
bounded recovery, not full useful phone latency or uninterrupted start acceptance.

Issue [#609](https://github.com/AlterMundi/DaimonApp/issues/609) separates small
semantic continuation preparation from physical replacement. PR610/612 are now
receiving-selected, including nonce-bound full-read/checkpoint cycles, exact
later tails, one outstanding operation and finite rearming/request bounds.
Actual Luna low qualification produced two semantic checkpoints while Qwen stayed
open, followed by two separately committed Qwen replacements and a manual
reconnect, each with corrected-key text and decoded PCM. That digital fixture
predated the subsequent negative phone trial; it did not prove sustained device
use, natural-pressure renewal or physical hearing.

The phone trial then exposed separate original-audio archive exhaustion, late
input reservation while tools were pending, and recursively escaped inherited
reconnect language. PR614/615 are receiving-selected with workspace613 over the
compatible native590 composition. Reconnect preserves inherited language bytes;
requested tool results can settle within the reserved input margin; selected
original holds preserve pending audio through ASR/restart until matching archive
handoff. Existing64k/48k/600s diagnostic and storage bounds remain unchanged.
A new bounded digital regression against the selected composition completed in
92.149seconds: two real Luna low semantic checkpoints, two committed Qwen
replacements and one manual reconnect, with three complete corrected-key text/
decoded-PCM responses and a1375byte reconnect seed. The selected native's separate
20empty-visit regression passed with byte-identical inherited language. These
checks cover different scopes; the paid provider fixture did not execute20visits
and neither proves natural-pressure acoustic handover or sustained phone use.

A subsequent sustained-phone trial again hit the local input bound: its semantic
checkpoint covered nine events while all sixteen events had been incorporated.
The first close preceded the UI deployment; a later reconnect ended with an
observed client disconnection whose cause remains unproven. PR624 removes the
checkpoint-tail barrier without changing bounds. Receiving-selected625/626
coordinates deferred controls and wholly unsent audio at the owner boundary,
while preserving all required tool-result answers. Actual Qwen wire-induced
pressure crossed two native replacements and returned three corrected-key text/
PCM answers; sustained natural phone acceptance remains outstanding.627/628 are
also receiving-selected for ordinary Conversation speech reserve and explicit
failed-history recovery; these are separate from Avatar continuity.

A later browser regression reproduces immediate first-response failure when a
reconnected AudioContext inherits the prior visit's75second playback deadline.
The browser repair resets that clock, keeps continuous PCM fragments adjacent
with80ms arrival reserve, and separates distinct assistant interventions by180ms.
Source qualification and physical receiving/hearing acceptance remain distinct.

The pending hold is not permanent archive closure. Archive transfer/retirement,
long/noisy real speech, useful latency and actual phone continuity remain open.
See [the context contract](interaction-live-context.md#active-continuation-preparation-5november2026)
and the concise Shared Resources current receiving guide for exact selection.

The session workspace foundations606/607 and UI613 are also receiving-selected,
with the619–622 compact-layout and shared title-control follow-ups. Source tests, actual receiving delivery
and human acceptance remain distinct. OpenAI comparison is now current; Gemini is
explicitly deferred without balance and must not be called for qualification.
Full useful Qwen audio after repeated replacements, manual reconnect, physical
hearing and every prior milestone obligation remain part of this goal.

## Session workspace and adaptive header —4November2026

Nicolas selected #602 as a complete interface/routing change, with #603 direct
input, #604 session rail and #605 technical event view. Preserve the Avatar
continuity work while implementing this base-experience refinement in milestone8.

The authorized inventory covers all owned sessions. Following the5November
phone feedback, the collapsible column shows sessions active within24hours, with
fresh running/tool/active-goal sessions first, then conversation activity. Observer
refresh alone does not qualify an idle session. Hidden old rows do not change
existing pins, frozen captures or drafts. Existing Telecodex markers and fresh
observer facts represent work, active/blocked goals, human requests and results
to review. Unknown/stale observations stay explicit; color is not the only cue.
The latest-message bubble uses an exact current source/revision reply. A separate
pin selects the default destination; no pin means integration. Expanding a session
shows its live conversation and temporarily targets it; Back restores the previous
explicit pin. Freeze destination and question scope at capture/submission, keep
drafts and uncertain originals, and never silently route a stale target elsewhere.
Text and ordinary Conversation speech sent to a pinned worker bypass an integrating
model turn; observer visibility does not imply another model call per message.
Avatar delegation remains independent. Reuse existing native admission/history.

Keep compact Mute/Solo and pin controls beside session titles in both the menu
and individual updates, synchronized through the existing audio mix and one
workspace pin store. Reset audio filters sits above the menu controls. Pin/reply
selection closes the menu; audio controls keep it open. The destination line
above input shows the selected pin and provides unpin. Expanded sessions expose
a terminal-symbol view of
the harness events actually available (tools, commands/output, exposed reasoning
summaries), replacing session-specific Under the hood content while retaining
useful app diagnostics. Do not invent hidden events or create a transcript store.

The header compacts to one line on deliberate forward scrolling and reappears on
reverse scrolling or header focus, including the pending/status lane. The compact
session menu opens upward from above input. Programmatic speech-follow scrolling must not
hide it. Preserve readable identity, header actions, keyboard/touch access and
reduced motion. Qualify desktop/mobile combined pin/back/reply/text/voice/audio
and live-tool journeys without Telegram or model/provider expertise.

Implementation checkpoint: #606/#607 provide the merged metadata, exact
session-destination and explicit workspace-grant foundations. Merged #613 adds
the rail, temporary expansion, exact latest-message reply,
grouped audio and selected native technical history, preserving the existing
composer and Avatar scope. Its bounded reader exposes available tool/output and
reasoning-summary events without widening the global feed or adding a transcript
store. See [the maintained workspace contract](interaction-session-workspace.md)
for input precedence, limits, permission loss and qualification.

Retained final-result availability is distinct from unreviewed-result status:
the latter remains unknown rather than being inferred from work completion or
viewing. The adaptive header and combined workspace have synthetic actual-shell
Chromium coverage at1280px/390px, including deliberate scroll/focus and draft
preservation. Native/HTTP text and recorded-ASR voice qualification uses synthetic
peers with zero models. On5November2026 the combined workspace613/phone614-615
composition was receiving-adopted: native590-compatible sourceb5d300a9,
web613-615 composition, UIb7092302eace. The existing shared-Home owner has its
explicit workspace grant; other device scopes remain unchanged. Actual owner
metadata, capabilities and served assets were verified while preserving native
work, Core, journals and original protection. Combined exact-staged HTTP/ASR/
restart and desktop/mobile Chromium journeys passed. This is receiving delivery,
not phone/hearing acceptance or closure of the complete base-experience roadmap.
The preceding Avatar phone trial was negative; sustained Qwen acceptance remains
open. Keep the compatible native reader on rollback; never restore journals or
replay originals. The current operator selection and qualification remain in
Shared Resources' maintained Interaction receiving record.

## Shared attention backend —4November2026

The next source increment reserves a complete execution's maximum provider
attempts in the SAME SQLite transaction that claims its fresh native writer.
The parent account is independent of the sixteen retained detail records.
Pause/resume, restart, source succession and detail pruning do not replenish it;
unknown or known-unsent outcomes stay conservatively reserved. An initial
`configure_resources` uses the shared owner handler while paused at the exact
current generation; a new contract UUID cannot overwrite an existing account.
The contract supplies total/per-execution attempts, complete request bytes,
execution seconds and a fixed expiry. Status labels these as reserved request
attempts, never token or monetary spend. Configuration neither resumes attention
nor changes native goals or a provider account. No receiving account is created
by this source work. The last native-submission callback now reads the exact
already-reserved allocation after owner/generation checks, without charging it
again. Tagged work requires `turn/startBoundedIfIdle` with that allocation;
missing/expired allocations and old servers refuse without an unbounded fallback.
Existing immutable workflows now retain their actual attention execution's
original account and generation. Each fresh delegated worker reserves its own
allocation in the same transaction that claims its exclusive local execution;
it cannot create a target account, replenish the original account or reuse a
physical writer. Busy routed workers retain attention legs in the existing
pending queue, including across physical turn changes. Both the common steer
boundary and final native admission refuse attention work. A worker finishing
between selection and that check reserves a fresh successor instead of using
the stale handle. The native request carries attributed internal tool context,
with the human prompt empty; selected attachments currently refuse explicitly
rather than being discarded. Worker results retain the attention generation,
so their return to the integrator also needs a fresh reservation. Scoped pause
selects root and delegated physical executions; the sixteen-record bound counts
all live cancellation targets and prunes only terminal/transferred details.

Source qualification includes conserved reservations, duplicate-claim refusal,
pause before/after child admission, bounded result returns and capacity retention.
The full text suite passes524 tests (one existing ignored), including the explicit
Resume regressions below. The routing queue
regression is local qualification, not a native routed-worker journey or live
receiving acceptance. Explicit Resume now advances the retained workflow's attention generation only
while its original entry/native grant remains live. Only return legs with no
local/native submission binding and reserved/retained-unsent phase advance;
accepted, submitting, uncertain and previously linked evidence stays unchanged.
It neither allocates resources nor creates/retries an input. Focused tests prove
the same queued step can claim its fresh conserved allocation after Resume and
that replacing the native entry cannot revive an old workflow. Scheduling that
known-unsent work and the actual native busy-worker journey remain unqualified.
The bridge now distinguishes the native idle-admission error's exact
`submitted:false` plus `notIdle`/`pendingTriggerTurn` reasons from a permanent
rejection or uncertain delivery. Only an idle-only bounded request selects this
known-unsent outcome. It retires that execution's unsubmitted ownership without
refunding its reservation. Workflow returns use the existing finite retry/backoff
journal; a delegated step enters the existing retained-unsent recovery lane only
with its exact unsubmitted child-ownership proof. Unsupported methods, plan mode,
missing proof and uncertain/accepted inputs do not select capacity recovery.
Native socket regressions verify both contention reasons without start/steer
fallback; store regressions preserve the same instruction/account across recovery
and refuse to downgrade an ACK. Actual combined native/receiver acceptance and
automatic queued-child recovery remain unqualified. Typed attachments, positive
native agent/reviewer allocation, external-tool inference, the finite producer
and receiving acceptance remain unfinished; do not activate this increment as a
complete heartbeat.


Nicolas requests a heartbeat joining new Matrix messages, assigned tasks,
authorized session progress/results, presentation and iteration through Avatar,
and selected experience/discovery evidence for Bitácora. The continuing native
integrator owns judgment and routing; there is no second I/O reasoning session.
The [single Matrix310 plan](https://github.com/AlterMundi/daimon-matrix/issues/310#issuecomment-6621485717)
records that path under the full Matrix437 foundation goal.

The backend separation already belongs to #452. Core attention, state and
single-writer admission must work independently of Telegram credentials,
polling, topics and API availability. Web, Avatar and Telegram are client/adapters,
not core prerequisites. Reuse the existing journals, observer, owner controls and
native return path; do not introduce another scheduler or task/goal store.

The initial extraction moves the existing maintenance runner into transport-neutral
`src/backend.rs`, with receiving callbacks in `src/app/backend.rs`. Ownership
renewal, native-output recovery, known-unsent returns and retained artifacts keep
their existing journals. Optional Telegram projection remains an adapter callback.
Idle cancellation now exits the wait immediately; a journal recovery already in
flight retains its existing outcome rather than being abandoned halfway through
an external effect. This extraction does not activate new inbox discovery,
model turns, attention policies or Bitácora publication. Native goal/history,
uncertain operations and current configuration remain authoritative.

Future selected discovery must batch only new source-linked revisions with durable
cursors, backpressure, pause/stop and enforced inference/cost limits. The timer's
no-news path requires no model. A light model may classify genuinely new evidence
or draft a summary; execution and deeper work use the existing selected sessions.
Evaluate Nicolas's Instant suggestion against actual client availability and
account limits; Chat availability is not proof of a free backend model route.
Do not change ordinary worker/integrator models to implement this role.

Qualification must include tokenless/Telegram-disabled operation, loss of the
owner fence, cancellation between recovery operations, exact-once retained returns,
and the actual Matrix→integrator→worker→Avatar/Bitácora path as each part lands.
The extracted runner and tests do not establish that complete receiving loop.

## Native voice foreground — human correction,1November2026

The next implementation is a native speech-to-speech conversational layer
**above** the existing integrating Conversation. It talks with the person,
helps formulate a useful prompt, delegates only content needing resolution to
the existing Sol integrator, remains conversational while that work continues,
and speaks the integrating returns. It does not directly replace or reroute the
integrator's persistent workers. The modular ASR→Sol→Qwen TTS route remains
available for ordinary chat and recovery; it is no longer the architecture to
polish into the primary fluid avatar conversation.

Reuse the retained15/18/26October research and existing ingress, source,
question/result, correction and recovery boundaries. The scoped foreground
model/voice change is now selected; this does not change the models of ordinary
chat or existing native jobs. First engineering candidate: Gemini3.8Live with
the existing server credential. Both ordinary and extended-thinking Live model
metadata were read successfully; catalog availability is not a qualified session,
Spanish/device experience or latency measurement. The
[native foreground implementation contract](interaction-voice-foreground.md)
records the separation, known seams, bounds and next delivery path. Historical
modular decisions and their useful evidence remain below with their dates.

The1November canonical-question pilot was receiving-qualified at
backend2f7bbdf4b482 (PR512), UIf26ddac2f03e. Subsequent exact receiving
selection belongs to the maintained
[receiving operation](https://github.com/compaii/shared-resources/blob/main/docs/services/interaction-receiving.md),
not the older qualification snapshots in this roadmap. It keeps complete work products separate from concise
spoken presentation and makes admission acknowledgment no stronger than the
observed request-sent outcome. Exact offered canonical returns support bounded
revision-checked pagination; partial input transcripts and empty output metadata
are handled. Browser interruptions retire old output between chunks, with
Chromium offline waveform evidence for old silence and fresh playback.

Complete canonical pending questions and their choices now reach the same return
watch. Their capture-version availability reaches the client before question
audio and freezes at the first local acoustic marker, without late widening.
The no-marker arm-time fallback stays frozen; answers retain the existing
originals→Sol→native authority path. A real Gemini/CPU/Sol question-answer-result
journey and a separate full-avatar browser scope/caption/original/return check
are recorded below in the qualification protocol with their distinct limits.
Missing final interpretation/manual-end ACK closes to retained review after
15seconds rather than waiting indefinitely. These changes do not establish
physical hearing or useful device latency.

An actual mounted Gemini/CPU/Sol6.1 journey retained three exact originals in one
formulation, dispatched once to a simulated worker, preserved its complete
1851character report, and returned/spoke the requested short conclusion after
Sol read both report pages. An independent real Chromium/worklet/CPU/Gemini
trial with fake microphone/local owner confirmed two originals without Send
and completed a correct spoken answer through11Web Audio buffers. These are
complementary bounded digital observations, not one full physical-device trial.
See the [qualification record](interaction-qualification.md) for limits and
retained failed attempts, which were not replayed.

A later rendered390pxConversation/avatar qualification joins the shipped capture
worklet/output/IndexedDB with actual CPU/Gemini/Sol integration and an actual
worker in one journey. A casual eclipse answer is interrupted and corrected to48;
the independent worker's complete60-prime report returns as the requested7699sum.
Only work originals delegate. The96.8ms input-request→source-stop-call interval
is not acoustic silence/hearing. Synthetic injected media/actor, muted output
and excluded ordinary app.js/shared-login bootstrap keep phone/physical and
full-product acceptance distinct; see the qualification record.

Full applicable CI and exact receiving bytes/capabilities passed for the selected
runtime. Physical microphone/hearing, the full avatar journey on the person's
phone, echo/noise, interruption/correction and useful real-world latency remain
open. The753ms synthetic detected-end→browser-playing interval does not establish
final-speech→heard latency. The requested phone trial remains pending. This
advances the selected architecture and does not complete stages2/3/necessary4
or the retained Android/Beacon/iOS/base obligations.

## Navigation and current selection

Human priority restored, 31 October 2026: close stage2 continuous avatar voice
with the responsive foreground from stage3 and the attention required from
stage4 as one usable experience. The same native goal/accounting continues.
The independent Android client remains supported with its unfinished native
mixing/Beacon/iOS work; it does not displace this current outcome. Accepted detail
fixes and earlier maintenance are not work to repeat. The
[lost-response/reload journey](interaction-streaming.md#continuous-voice-lost-response-and-reload-recovery--31-october-2026)
adds synthetic integrated recovery evidence; actual provider/device/echo/noise
and useful-latency acceptance remain distinct and unfinished.

Human selection, 2026-10-29: the next delivery focus also includes an independent
Android APK with native audio ownership, usable as the sole client of a hosted
daimon. Reuse the web conversation and shared login; Telegram stays optional.
Nicolas8November also selects Android system Share into the existing composer: text/links, images/multiple images and files, explicit review before Send, bounded private staging and preserved capture/drafts. Full Share receiving and phone acceptance remain unfinished.
The [native client plan](interaction-native-clients.md) defines the foreground
pilot, native audio/focus, progressive/background follow-up, future Beacon
mixing/filters and iOS equivalent. This explicitly selects the necessary part
of stage6 now; it does not complete or discard unfinished stages2/3/required4.

| Scope | Plan | Execution |
| --- | --- | --- |
| Full product vision | This document and [Matrix parent #313](https://github.com/AlterMundi/daimon-matrix/issues/313) | [Project14](https://github.com/orgs/AlterMundi/projects/14) |
| Accepted base and remaining v0.2 obligations | [v0.2 plan](interaction-v02.md) and [qualification protocol](interaction-qualification.md) | [Milestone8](https://github.com/AlterMundi/telecodex/milestone/8), [#208](https://github.com/AlterMundi/telecodex/issues/208) |
| Current v0.3 continuous-voice delivery | Executable plan below | [Milestone9](https://github.com/AlterMundi/telecodex/milestone/9), [#301](https://github.com/AlterMundi/telecodex/issues/301) |

Issues carry their owning milestone; milestone descriptions link back to the
relevant plan. A native goal is an execution continuation, not the only place
where the roadmap can be found. Update these existing records when scope changes;
do not create a competing plan in a new conversation.

## The complete horizon

1. **One conversation, many persistent jobs.** Independent authenticated app,
   text and voice, retained routing, intermediate/final returns, useful questions,
   steering, and continuity across app/Telegram/CLI. This is the human-accepted
   functional base; specific remaining obligations stay in milestone8.
2. **Genuinely continuous voice.** Recognize during speech, show revisable
   captions, stream useful output, handle pauses and endpointing, and interrupt
   speech without losing the conversation or cancelling work. Current file-ASR
   does not meet this stage. This is the next selected outcome.
3. **Responsive dialogue separated from long reasoning/work.** A fast foreground
   conversation remains available while integrator/reasoner/native workers run.
   Reuse the persistent task registry, native sessions and versioned observer.
   Architectural separation does not authorize an unrequested model change.
4. **Attention and coordination.** Order simultaneous progress, results and
   questions; track what was actually heard; avoid overlapping voices and stale
   answers; let corrections reach the right ongoing work. Implement the part
   needed for stages2/3 now, retain broader scheduling work in the roadmap.
5. **Continuity across clients and bodies.** Carry the same authored conversation,
   permissions and useful context across devices and authorized embodiments,
   including cross-body work. Cross-body Weave/sync implementation belongs to
   the Matrix workstream; this goal does not duplicate it.
6. **Situated embodiments.** Android native-audio pilot is now selected under the
   [native client plan](interaction-native-clients.md); iOS audio parity, native
   mixing/filter work and receiving acceptance remain unfinished. Native mobile,
   physical/Bluetooth badge, selected
   camera/visual and gesture interaction, appropriate local audio handling.
   Existing selected images do not mean continuous camera/video is enabled.
7. **Full individual and collective daimon experience.** Evolving per-being
   visual/sonic expression, appropriate memory and personal continuity,
   multi-human/tribe collaboration and accessible profiles. Preserve distinct
   identities, audiences and authority while expanding the experience.

Stages2/3/4 are being developed together where they depend on each other. The
selected Android part of stage6 proceeds with them; other stages5–7 remain the
visible horizon, not hidden prerequisites or completed features.

### Freehand as a Gateway harness — planned

Qualify [Microsoft Research Freehand](https://github.com/microsoft/FreeHand)
as another selectable Gateway harness. The alpha exposes a headless CLI:
activity goes to stderr, the final summary to stdout, and the native session
can be resumed. Freehand gives the model one shell and control of its context
and timeouts. Its [paper](https://arxiv.org/abs/2612.02442) reports gains with
frontier models in its evaluated settings and weaker results with lower-tier
models; treat those as published results, not Gateway acceptance.

- Run it like the other Gateway harnesses, with the same system
  permissions and no sandbox.
- Bind the Gateway topic to the exact Freehand session in durable storage. Qualify reattachment after worker restart without silently
  selecting the directory's last session or replaying an uncertain original.
- Map goals onto the existing [Gateway-run goal lifecycle](native-goals.md#gateway-run-goals-for-other-harnesses).
  Evaluate an end-of-reply `/goal` line as a control input to that lifecycle,
  not as a separate goal store. Verify pause, resume, and completion.
- Compare Freehand and an existing Gateway harness on one representative
  repository task, with the same frontier model, budget, and acceptance
  tests. Record task success, time to first visible response, total time,
  cost, and whether the same session resumes and publishes exactly once.

This roadmap item does not install or enable Freehand or change any default.

## Dedicated voice view and attention — human selection, 28 October 2026

Tap the existing avatar to enter a fullscreen avatar view dedicated to direct
voice with the local integrating Conversation. Preserve the normal timeline,
composer, explicit Send, draft, files and reply destination for return. Voice
mode must not inherit a focused worker reply or consume attached draft files.
Its temporary Conversation-only mix must not overwrite ordinary Mute/Solo.
Keep capture opt-in foreground-only, bounded and recoverable on exit/failure.

Conversation-only audio also needs awareness of meaningful internal returns.
Reuse already received, revisioned result/question events, not continuous model
polling. Intermediate progress is not an announcement trigger. Distinguish a
session's final message from completion of its whole task; retain corrections,
stale/current state and actual question ownership. Coalesce and deduplicate brief
spoken offers such as “There is a result from X; would you like to hear it?”
without reading the whole result or interrupting the human's speech. Make the
selected offer reference available on demand to the foreground conversation,
so a reply can resolve its subject without copying every session's history.
An offer never answers, approves or cancels a pending question. This attention
work remains part of #303/#304; a fullscreen shell alone does not complete it.

## Evidence and research used for architecture selection

The updated Collective Research speech frontier and integrating-conversation
studies guide experiments. Keep their audience restrictions; do not publish the
private corpus. Recheck selected provider documentation and actual receiving
capabilities before implementation. Relevant public primary sources include
[Agents Thinking Fast and Slow](https://arxiv.org/html/2410.08328v1),
[LiveKit delegation](https://docs.livekit.io/agents/logic/patterns/subagent-delegation/),
[Kyutai Unmute](https://github.com/kyutai-labs/unmute),
[Qwen streaming ASR client events](https://www.alibabacloud.com/help/en/model-studio/qwen-asr-realtime-client-events)
and [server events](https://www.alibabacloud.com/help/en/model-studio/qwen-asr-realtime-server-events).
These establish documented designs/contracts, not an independent performance
ranking or this account's entitlement. Native account WebRTC previously returned
synthetic audio, but that alone did not qualify backing-work admission, real
microphone/speaker use or the full production journey.

## Current v0.3 executable plan

## Outcome
From the human-accepted functional app, deliver genuinely continuous voice and a more responsive conversation: recognize speech while the person speaks, begin useful speech promptly, allow interruption, and keep long native jobs progressing with coherent intermediate/final communication. Implement roadmap stage 2 together with the useful separation from stage 3 and the attention coordination required from stage 4. A streaming demo that weakens routing, recovery or ordinary chat is not the outcome.

Baseline: immutable `interaction-functional-sol-2026-10-26`, web/scripts source2917d8ee and native source6eff7b4. Preserve the earlier baseline tag. Prepared streaming ASR now uses Gemini with exact-original reuse; Groq final-file ASR remains the fallback and Qwen API supplies TTS (PR341). Revisable live captions and progressive spoken output are receiving-enabled. Complete continuous voice/full duplex and measured responsiveness remain unfinished. Parent: AlterMundi/daimon-matrix#313; Project14; previous integrated milestone: #208. PR300/#263 ordered-image support is now receiving-deployed with native sourced6667ba8 and web source884f884. It remains outside the earlier immutable tagged baseline.

Human clarifications, 2026-10-28: continuous realtime dialogue uses the local
**Conversation** track only, equivalent to Solo Conversation. Direct internal
tracks remain muted while their progress, results and questions stay visible and
their jobs continue. Meaningful results and missing decisions must still reach
the human through an attributed offer in the integrating Conversation, including
when internal audio is muted. Use the existing bounded, revision-aware native
return journal and selected reporting policy; ordinary progress does not require
another model rewrite, and no model polling or second task queue is implied.
The integrator retains progression and final-return responsibility until the
required successor work finishes. Explicit Listen remains available. Never blend
the raw multi-session audio queue into the local voice dialogue. Receiving source
and digital qualification do not establish complete device/hearing acceptance.

## Architecture and execution sequence
1. **Inspect and measure the existing path.** Reuse current PWA/shared auth, fetch-SSE events, player, ingress journal, observer, native session routing and results. Record actual capture/final-speech, partial/final ASR, commit, first useful model text, first playable sound and interruption-to-silence times on the same journey. Existing accepted behavior needs no generic repeat test. Consult the updated Collective Research speech frontier and prior native WebRTC/Talker-Reasoner evidence. That evidence is not a provider benchmark or a production entitlement.
2. **Choose the smallest complete streaming path.** Compare the already exercised native account WebRTC route with modular streaming ASR + foreground response + incremental TTS. Inspect supported native admission/handoff behavior before choosing: a realtime connection must not silently start unintended backing work or suppress useful returns. Recheck selected primary provider docs, existing credentials, Spanish/English support, actual capacity and grants. Start with existing resources; do not assume a free GPU or buy a service. Preserve the current text/file-ASR fallback.
3. **Streaming input and durable utterance commits.** Send bounded audio chunks while recording; render revisable transcript deltas promptly. Partial hypotheses are display/preparation data, never executable human instructions. Retain utterance identity and ordering; explicit Send commits exactly one original. An optional conversational endpointing mode must be explicit and handle pauses/corrections; retain push-to-talk. Discard never dispatches. Reconnect observes the existing outcome, without blind re-transcription or native replay. Preserve selected image/text context and transient raw-media retention with durable transcripts.
4. **Responsive foreground separated from long work.** Preserve the existing integrating role and persistent jobs while selecting the voice foreground independently. The earlier rejection of Qwen as the integrator does not prohibit the subsequently human-selected Qwen voice foreground. Gemini and Qwen now have foreground adapters; the prepared OpenAI Realtime candidate still requires access and integrated qualification. The human has also selected an OpenAI voice comparison. Keep role, model, transport and account access distinct. Stream useful response text and playable speech; do not manufacture filler to improve a latency metric.
5. **Duplex and attention.** Barge-in fades/stops audible output immediately, preserves what was heard and unsaid, and lets the person correct/continue. It does not cancel native jobs. Coordinate simultaneous session updates, questions and foreground turns; useful intermediate/final results remain visible, ordered, attributed and deduplicated across app/Telegram/CLI. Avoid overlapping voices and stale spoken answers. Keep bounded context and versioned observer freshness; no mandatory extra LLM rewrite of every callback. Preserve explicit goal controls and direct-topic ingress boundaries.
6. **Deliver and qualify one coherent experience.** Keep the existing interface, Follow, accessible controls, ASCII and click-free Beacon/ducking working. Finish the relevant pending fixes rather than rebuilding accepted functionality. Ship progressively behind the existing configuration path with an actual rollback to the tagged baseline; once new durable formats exist, rollback must retain a compatible reader. Publish current source/deployment/health/operator guidance through existing shared records.

## Acceptance and evidence
- Streaming captions appear during speech; one committed original routes once with its context. Finalization and provider failure are visible and recoverable without losing or duplicating input.
- Useful conversational response is measurably faster than the tagged baseline on equivalent short Spanish/mixed-English journeys. Target under one second from final intended speech to first intelligible sound for simple turns where the chosen stack supports it; report actual distributions and conditions, never promise provider latency or count filler as success.
- Long speech, pauses, self-corrections, barge-in during playback, noisy/echo conditions, background/foreground transitions, network loss and late worker returns retain their meaning. Test automatic mechanics with synthetic/delayed workers and bounded fixtures; use real providers only for uncertainties they can resolve.
- Speak while a long native task and another question/result are pending; interrupt, answer/correct, reconnect and finish the conversation without visiting session topics. Stop audio and cancel work remain different actions. No unseen concurrent dispatch, duplicate result, lost draft, capture or answer.
- Measure partial/final ASR, final speech-to-useful audio, inter-segment gaps and barge-in-to-silence separately. Track the heard portion. Real phone/hearing acceptance is separate from digital evidence; do not reopen the obsolete generic testing request already answered.

## Existing work and limits
Reuse #271 for streaming ASR/latency/recovery, #278 for speech providers/voice character and Voice Lab, #297 for shared backend goal controls, #61 for pending, and #208 for remaining integrated experience. Retain the receiving-deployed PR300 image-array capability and finish any remaining #263 acceptance and v0.2 polish; cosmetic work is not a prerequisite to exploring continuous voice. Internationalization relevance remains #295. Native mobile/badge/video, cross-body Weave and the full later roadmap stay future work unless needed and explicitly selected. No global Stop, new hardware capture, background peer attention, credential uploads or uncertain input replay.

Progress and remaining gaps belong here and in the linked issues. Complete this milestone only after the integrated receiving experience is delivered, with its real limitations recorded.

## Turn-taking component evidence

The [CPU turn-taking candidate](interaction-turn-taking.md) records the pinned
Smart Turn v3.2 runner, measured resource/timing bounds and contrasting synthetic
versus author-held-out Spanish results. Optional avatar-mode source now connects real VAD, capture-generation fences
and the existing original recovery path. Explicit-avatar continuous mode is
receiving-enabled through PR421/422; PR427 now installs bounded ordinary canonical
result/question returns through Conversation alongside declared workflows. These
component deliveries do not complete stages2/3/required4: foreground responsiveness,
integrated speech/coalescing, physical echo/noise and actual useful-audio latency
acceptance remain unfinished.

## Delivery tasks

### Current refinement toward an approachable Avatar — 4 November 2026

This is the next execution slice of #301/#303/#304, with provider comparison in
#278 and input recovery in #271. It refines stages2/3/required4 rather than adding
another roadmap. Human selection: keep the existing diagnostic context/session
bounds unchanged while repairing continuity; compare OpenAI voice; make Avatar
the same daimon's approachable face, with model-independent integrating roles.
These are selected design requirements, not a claim of new runtime delivery.

Later4November priority: finish Qwen workflow first, then OpenAI GPT-Live.
Gemini qualification, including Extended Thinking and its distinct lifecycle,
is deferred for lack of account balance in #599. Do not run Gemini trials while
that hold applies. The current diagnostic context/visit bounds remain unchanged.

The Qwen integrating-model experiment is completed historical work, not a
pending migration. The human rejected that model for the integrating role.
Preserve the supported ability to change integrator provider/model deliberately;
do not pin that role permanently to Sol or confuse the independently selected
Qwen voice layer with a return to the abandoned integrating-model experiment.

**Observed state.** PR597 supplies manual reconnect and exact-original recovery
on top of the Qwen native foreground. Actual human feedback confirms the ordinary
voice is now recognizable and exchanges can be fluent. Sustained continuity is
not accepted: three selected4November trials closed after approximately117,
201 and70seconds at `native-dialogue-context-input-bound`, with checkpoint
requests but zero installed provider successors. This is our conservative local
admission bound, not evidence that the provider exhausted its real window.
The existing rollover path requires an idle acoustic/output/tool floor and an
incorporated native checkpoint. The exact blocking condition still needs a
retained diagnosis; checkpoint acknowledgment alone does not establish handover.

**One conversation, replaceable voice connections.** Preserve three distinct
lifetimes: the human's durable conversation, a finite opt-in microphone visit,
and each replaceable provider connection. Compression or replacement must not
finish the human's task, stop native jobs, clear pending questions, or pretend
that a configured visit-duration cap has disappeared. The currently selected
600second visit and all existing capacity bounds remain unchanged in this repair.
A later longer-visit policy is a separate explicit configuration change after
continuity qualifies. No always-on microphone or background listener is implied.

**Continuity workflow to implement and qualify:**

1. At open, assemble a compact, versioned identity/capability packet plus the
   latest acknowledged integrating checkpoint and recent source-linked delta.
   Identify Avatar mode, current modalities, available tools and their limits,
   and how the integrating role provides memory, deliberation and work access.
   Include current conversation purpose, human corrections, unresolved requests,
   pending questions/results, and heard/interrupted speech. Do not load every
   worker transcript or the entire memory corpus into the voice prompt.
   Manual reconnect creates a new visit UUID. The reconnect-continuity candidate
   adds an authenticated exact prior checkpoint/tail copy, native source linkage
   and pre-provider hydration, preserving earlier visits through repeated opens.
   See `interaction-live-context.md` for `resume_read` and source-bound `open`.
   This candidate is not receiving/device acceptance. Qualify reconnect after an
   acknowledged checkpoint; keep pending-effect receipts independent and never
   reopen old provider sockets or replay work.
   The closed-oversize candidate now requests the existing integrator's complete
   semantic checkpoint and waits boundedly before opening another provider.
   Prior pressure requests and reader revisions remain fenced, and an oversized
   summary cannot retire exact sources. Pending preparation retains the last
   established visit for another explicit reconnect. Native integration and
   receiving/useful-audio qualification remain separate from preparation.
2. Keep canonical human originals and assistant utterances available to the
   integrator through ordered deltas with an acknowledged cursor. A complete
   selected history remains readable on demand; do not resend it each update.
   Summaries retain exact source ranges/revisions and do not replace originals.
   Durable memory curation belongs to the integrating role, not the ephemeral
   provider. No unrelated private-history import follows.
3. Before the existing hard reserve is exhausted, produce a semantic checkpoint
   through the current native contract. Account separately for bootstrap text,
   PCM, internal updates, tool output and generation reserve. Measure checkpoint
   latency and remaining headroom; a fixed trigger alone cannot guarantee time
   to obtain a checkpoint. Budget the successor packet so it can actually fit
   with room for further speech. Bound internal tool returns and fetch details
   by reference rather than repeatedly pasting full state.
4. Prepare at most one successor from an acknowledged basis. Commit the switch
   only at a provider-appropriate safe boundary with exact original/tool/question identities
   preserved. Separate a durable raw recording awaiting interpretation from
   audio still in flight: neither silently discard it nor let it create an
   unexplained permanent renewal barrier. Any relaxation of the current floor
   needs explicit supported ownership and a regression, not a skipped check.
5. Record fixed, bounded reasons when renewal cannot proceed: checkpoint absent
   or stale, new input, output not drained, unresolved original, tool/effect in
   flight, successor setup failed, or generation changed. Reuse the existing
   close/reconnect diagnostics and retention; do not add a transcript log per
   tick. A checkpoint request and a socket-open receipt are separate from a
   committed successor and useful audio after it.
6. If remaining reserve cannot cover safe renewal, pause new provider admission
   before the hard failure, preserve owned originals and show one understandable
   reconnect/review action. Do not accumulate an unbounded audio queue or replay
   an uncertain operation. Keep Check observational and Retry tied to the same
   exact original. A finite logical visit ending is a distinct normal outcome.

Provider-side compression/resumption can support this workflow, but does not
replace the canonical checkpoint, source history or exactly-once work ownership.
Provider truncation is not semantic memory. Keep cost, retained prompt size and
connection lifetime bounded even when a provider allows longer contexts.

**Speech, identity and tools.** Use a short foreground operating prompt and a
small task-relevant capability description, instead of appending more repeated
policy paragraphs. Being identity, selected SOUL and appropriate remembered
preferences survive connection replacement. The same daimon speaks through
both interfaces; changing the voice model does not create another being.
Read-only task/result/pending views expose current observations with freshness
and explicit unavailable fields. Memory lookup, uncertain capability requests,
planning and actions pass through the existing integrating role with the exact
human request/corrections. The foreground does not choose workers, duplicate
orchestration or declare work accepted merely because it spoke a destination.
Keep detailed tool procedures in their owning backend/skills; expose callable
capabilities rather than dumping Codex-only skills into a direct provider prompt.

Ordinary speech is brief, useful and lightly poetic when appropriate; failures
need clear practical language. Do not narrate tool mechanics or announce work
on a simple greeting/test. For a task lookup, a short “I'll check our progress”
may be useful; otherwise perform the read quietly and report the result. Never
claim success before the actual receipt. Do not casually mention “Sol,” worker
sessions or model names; explain the real architecture clearly when asked.
Avoid filler, repeated permission questions and premature replies to unfinished
speech. A technical fault is not an occasion for a poetic metaphor.

**Present results where the person can use them.** Reuse the existing timeline,
viewers and For you ledger. Offer a concise spoken answer and a linked card for
the actual image/model/report/result; allow “show it,” “tell me more,” and a
short answer to the actual pending question. Preserve result revision, subject,
audience and responder ownership. Distinguish working, blocked, needs your input,
and result ready without exposing session machinery as the main navigation.
Coalesce ordinary updates, never overlap voices, and offer meaningful returns
at a conversational pause. Opening a result is not approval or task completion.

**Next delivery order and a first children/family pilot:**

1. Diagnose and repair renewal at the unchanged current bound. Demonstrate two
   real successor installations with source continuity, late work return and
   useful speech, plus deterministic blocked-checkpoint/empty-final/tool-race
   coverage. A longer timeout or several manual reconnects do not pass this.
2. Qualify the concise identity/capability packet and behavior with ordinary
   greetings, interrupted sentences, task-status questions, unavailable memory,
   delayed results, corrections and an explicitly named work destination.
3. Compare the selected Qwen baseline with OpenAI through the same originals,
   integration and return contract; measure useful audio, interruption, delayed
   tools, renewal and cost. Record hearing/device acceptance separately from
   mocks or generated text. Keep the current provider until a candidate passes.
   For GPT-Live, follow its own continuous-audio, transcript/delegation and
   playback lifecycle rather than inheriting Qwen/Gemini manual-turn mechanics.
   Start from the official workflow and relevant inspected implementations;
   redesign our transport/foreground seam where that produces a better result.
   The prepared Realtime adapter is not a prerequisite or a substitute for this.
4. Finish the result/question presentation slice above and exercise a guided
   family journey without Telegram, terminal access or knowledge of model/session
   names: converse, request a small creation, see/hear its result, correct it,
   interrupt, reconnect and continue. Visible microphone control and a clear exit
   must work. Respect each participant's actual data/tool permissions; do not
   inherit the developer's private sessions simply by using the same product.

The pilot is a bounded real-use acceptance step, not completion of all seven
stages or a reason to require the full #452 backend separation first. Android,
Beacon, pending navigation and other unfinished base obligations remain visible.
No new provider/account selection, limit increase, automatic attention or
continuous recording is performed by this documentation update.

Provider limits and OpenAI integration paths are recorded in the
[current service brief](interaction-avatar-services-20261102.md#4november-continuity-and-openai-integration-update).

Human clarification,2November2026: the native voice model is primarily the
conversational and prompt-formulation layer. Sol retains deliberate reasoning,
memory lookup, routing and coordination; persistent work sessions retain their
own goals and histories. Capture/playback/observer facts remain deterministic
application responsibilities. A bounded read-only session-status tool gives the
interlocutor observed facts without making it a second orchestrator. Complex
questions and work still pass to the integrator with exact human originals.
Durable memory remains DMK, not an ever-growing voice prompt or a duplicate
foreground task store. The comparison with cognitive layers guides separation
of responsibilities; it is not a literal human-brain implementation or evidence
that changing a model would solve missing plumbing. Recover earlier research
and scope decisions before inventing another architecture.

- [ ] #302: select transport and qualify architecture
- [ ] #271: streaming ASR, latency and retained-input recovery
- [ ] #303: responsive foreground with persistent native work
- [ ] #304: interruption, heard speech and concurrent attention
- [ ] #278: speech provider/voice qualification
- [ ] Integrated receiving delivery and current operator guidance


2November automatic-activity update: a distinct natural-Qwen-speech/noise native
protocol trial produced two provider-detected phrases and their correct spoken
answers on one continuous PCM stream. The opt-in automatic owner now preserves
exact originals, question scope and source readiness separately from the local
CPU/manual path. See the automatic-owner section of
[the foreground contract](interaction-voice-foreground.md). This advances the
noise/turn-taking repair; digital evidence does not close phone fluency, useful
latency or the remaining milestone obligations.


### Avatar provider and Instant comparison — 2 November 2026

The [dated provider brief](interaction-avatar-services-20261102.md) continues the
15/18/26October research. It compares native and managed speech routes, identifies
GPT-Live client delegation as an architectural challenger to the selected Gemini
foreground, separates Instant's text/tool capabilities from native audio, and
retains credit/access and phone qualification gaps. This research does not switch
providers, replace Sol, close milestones or authorize a new account/billing change.

### Retained selected Matrix reply progress

`matrix_status` remains an explicit, one-page operation. Select `request_id` and
`receive_next: true` to continue from that original's saved global inbox cursor,
or use `receive_after` for an explicit historical read. These selectors are
mutually exclusive. The existing request row stores progress; verified canonical
replies and cursor commit in one SQLite transaction. A failed page commits
neither. Only pages covering the saved cursor advance progress; explicit reads
ahead do not skip an unread gap. Existing rows migrate to cursor zero without
losing replies. The active tool owner is rechecked after SDK I/O, and
acknowledgment is rechecked at commit. Historical replies remain readable without
reviving work. No scheduler, peer activation, automatic input, new queue or
inference is enabled. This is a resumable selected-reply primitive for #452 /
Matrix #310/#437; new unsolicited inbox attention and its resource admission
remain unfinished.

### Matrix evidence in existing integrator attention

The explicit `workflow_attention` read also returns `matrix.envelopes`: at most16
oldest unincorporated canonical replies, with `has_more`, exact authorship and
revision, text size/hash and the existing `conversation_part` reader. It performs
no remote reads and copies no reply body into another journal. Current owner,
admission epoch and later human amendments determine eligibility; retired sources
remain readable as history but do not become current offers.

After actually reading/incorporating the exact source, `matrix_reported` records
its canonical revision on that same reply row. Exact retry is idempotent across
restart. This is an integrator assertion of incorporation, never hearing, a peer
response, execution approval or human-task completion. One optional64byte marker
and a partial pending index share the reply history's retention; no offer queue
or growing per-tick log is created. Workflow bounds remain unchanged and Matrix
has its own16-envelope bound so pending work is not displaced. Neither this read
nor its acknowledgment enables discovery polling or automatic model admission.
The periodic attention policy/shared resource admission and real receiving loop
remain unfinished under #452 / Matrix #310/#437.

### Shared persistent heartbeat admission control

The owner console `telecodex --control CONFIG heartbeat pause` and the scoped
integrator `heartbeat_control` operation (`action: pause`) use the same model-free
handler. `heartbeat status` observes its persisted flag/generation.
`heartbeat resume GENERATION` requires the exact current generation and only
clears the admission gate; it does not start a timer or grant an account/budget.
Default is paused. Repeat pause is idempotent, restart preserves it, and a later
pause invalidates older resume generations. One small record per configured
entry uses the existing state store; no growing operation log or second queue
is added. Human access needs no live native turn.

The control reports `attention_engine: not_configured` until a finite producer
contract is selected; configuration alone grants no inference funding. Its `owned_execution_control` now exposes
exact native interruption for server-owned executions, as described below.
Admission-paused is not provider quiescence: inspect each execution and its
terminal/unconfirmed observation. Ordinary human contact, shared maintenance,
goals and funding remain unchanged. Paired-human visible/audio reporting still
requires its own source publication binding.

### Heartbeat generation at existing native return boundaries

An optional server-owned `attention_generation` on the existing native-return
receipt closes its admission when the shared control is paused, missing or on
another generation. The existing transactional link/submitting checks and final
steering/submission validation use that same fence. Ordinary returns omit the
field, preserving their existing serialized history and separate policy. Pause
never invalidates presentation/history reads or drops a late canonical native
ACK. Resume never reopens a previous submitting/uncertain generation.

This adds no public source-tagging API or funding grant. The finite producer
and source/publication contract below reuse this fence; combined native and
receiving qualification is still required before activation. Fresh physical ownership and scoped interruption are supported
below; no public producer or automatic attention is enabled. A tagged receipt alone
is not proof that its physical turn is exclusively owned; do not use it as
permission to interrupt a human execution.
An RPC already between final validation and its ACK remains a retained
submitting/uncertain operation; exact ownership, interruption and terminal
observation must close that race before automatic attention is selected. These
checks do not establish provider quiescence.

For owned heartbeat collection, native `thread/status/changed: idle` is not a
terminal receipt. Current Core emits idle before the exact `turn/completed`.
The collector waits for that physical turn's terminal event, releasing ownership
only from observed terminal state. The ordinary legacy idle fallback is unchanged.
Application context and bounded internal work must both appear in the first
provider request; a context-only sampling pass must not spend the work's allowance.

### Exact heartbeat execution ownership and scoped pause

Only the serialized entry worker may link a tagged return to a fresh empty local
turn. Ordinary active-writer steering rejects that tag. The store verifies the
entry/native owner, current generation, absence of human ingress/collection or
other source bindings, and at most one unresolved heartbeat execution. Ownership
is retained beside the existing turn in the state store, with the exact physical
native ID added on its callback. Tagged execution requires native
`turn/startBoundedIfIdle`, with no fallback to `turn/start` or the unbounded
`turn/startIfIdle`: a local idle observation is not an atomic native ownership
fence or a resource reservation. Core PR11 extends merged PR10's idle primitive
with the required allocation. The bridge supplies its conserved attempts, bytes
and absolute deadline; it cannot refresh them during preparation. Socket tests
cover exact parameter serialization, unsupported servers, and missing/expired
allocations without input submission. The actual Core mocked-provider journey
refuses a busy human writer, then exhausts a one-request allocation locally
without a second bounded provider request. Native source/receiving selection
remain distinct; ordinary `toolOutput` uses start-or-steer and cannot establish
this ownership or these bounds by itself. Retain at most sixteen records across
the root account's executions, including delegated workers; all live cancellation
targets count toward that bound. Pruning never deletes native
history, source receipts or an uncertain execution. Turn deletion removes only
its matching ownership metadata.

Human/external steering crosses an ownership handover callback before its actual
provider write, after ordinary source admission checks. If handover wins, the
execution becomes transferred and heartbeat pause cannot cancel it, including a
later human physical successor. If pause wins, the input receives a known-unsent
rejection rather than entering a turn being interrupted. Prepared coalesced inputs
and active/queued steering use the same boundary. This ownership is independent
of canonical publication; transfer does not fabricate a human original.

Pause persists its admission fence before claiming an owned execution as stopping.
For an observed physical identity it uses existing exact `turn/interrupt`, then
reads that same native turn's terminal status. An interrupt ACK alone is not
termination. Missing identity, failed observation or nonterminal status remains
unconfirmed with its retained ownership; a late native ID asks only that owning
runner to interrupt its exact turn. Only known native rejection/non-submission
may release an owner as `not_submitted`. Resume never resets resource counters or
replays an uncertain input. The control never invokes session/global Stop.

This is source-level execution control, not a complete running heartbeat.
The finite producer and reserved workflow delegation are implemented below;
combined native admission/recovery and receiving qualification remain required
before automatic activation. Unreserved native agent/reviewer calls refuse. Native socket fixtures prove prepared
and active ownership refusal prevents provider writes while original work still
finishes; SQLite tests cover both race winners, late identity, restart and bounded
retention. They do not prove actual receiving-model cancellation or device hearing.


### Canonical reports reuse the existing integrating return path

A heartbeat-owned execution does not grant publication by itself. Its admitted
retained source must carry the existing paired-human integrating return authority.
For that source, completed native commentary and final answers already use
`interaction_native_messages`, immutable native thread/turn/item identities and
frozen native-return source associations. Reuse this path; do not create a second
report feed, fabricated human input, new audio queue or broad Tribe audience.

The scoped heartbeat admission pause does not retire those accepted source
reports. A regression covers accepted tagged source→pause→canonical commentary,
exact repeated item deduplication, preserved same-integrator currentness and
reader ownership, then ordinary source expiry without deleting history. The
existing foreground canonical reader and mounted native-voice pending-return
journey pass with these same `integrator_progress`/`native_returns` descriptors.
Native voice continues while awaiting an integrating return and source revisions
are revalidated before offers. This is source/fixture evidence, not actual phone
hearing or acceptance of a fully activated producer.

Meaningful actions, replies, results and pending outcomes belong in that same
conversation and its enabled audio surface. No-news ticks and routine incorporation
remain silent. The finite producer binds its human-selected source/purpose to this existing
report path; an execution tag or arbitrary peer text cannot manufacture that grant. Activation, real receiving cancellation,
successor ownership and physical device acceptance remain unfinished.


### Finite canonical offer producer (development, not receiving activation)

The existing transport-neutral maintenance cycle observes only while holding its
instance lease. `heartbeat configure-producer GENERATION CONTRACT_JSON` selects
`interval_seconds` (30–3600), `max_checks` (1–1024), `expires_at_unix_ms` (at most
seven days, independent of inference-account expiry), and `matrix_replies` and/or
`workflows`. Configuration requires paused exact-generation ownership, no unresolved
execution. It cannot replace/refill an
existing producer contract. Observation can retain authenticated sources while
execution resources are absent/expired/exhausted; it cannot reserve native work
or advance offer cursors until execution resources are available. Default remains
unconfigured and paused. An explicitly
owner-selected successor window can use the owner-only `heartbeat renew-window`
command described in [heartbeat controls](interaction-heartbeat.md#explicit-owner-renewal-of-an-expired-window).
It changes only the expired deadlines, conserves every lifetime counter/cursor,
and leaves admission paused. The owner-only `heartbeat renew-observation` changes
only a finite expired observation deadline by default. Its optional cumulative
`MAX_CHECKS` selects a finite successor after expiry/check exhaustion, conserving
the lifetime check count and pending uncertainty, with at most1024 remaining
checks and no inference-account change. Neither is a model action or
automatic renewal. Producer status retains one bounded last-check observation
and last successful source-check timestamp; neither proves execution/delivery.

One existing `bot_state` parent retains cadence, counters, source-review cursors
and the existing native-return journal. A check consumes its finite counter even
if source lookup fails. No-news checks admit no model. Each batch contains at most
four metadata offers/16 KiB, never copied peer text or fabricated human speech.
The parent stops at sixteen retained receipts, 256 reviewed source keys or
256 KiB; it does not delete native history or silently reset its capacity.
One unresolved batch/execution backpressures observation. Expiry, pause, shutdown,
missing binding and busy entry prevent new admission. These are observation and
request-attempt/byte/deadline bounds, not a token or monetary ceiling.

Sources are existing canonical Matrix replies and workflow attention, including
ready successors. No new remote Matrix inbox reader, private memory pooling or
peer wakeup is installed. Workflow observation scans four rows with a persisted
continuation. Matrix observation excludes already reviewed immutable identities
before its sixteen-result limit, preserving the manual view and separate original
incorporation. Source readers and original human/workflow authority remain intact.

The producer uses the existing fresh integrating return worker and mandatory
bounded native method. Reservation charges the existing account atomically with
exclusive local ownership. Known-unsent retries run only under the held lease,
retain the exact identity/account and existing finite retry bounds, and revalidate
admission freshness. An independently incorporated/stale known-unsent batch is
retired without claiming review, delivery or completion. Submitting/uncertain
inputs are never retried as new inputs. Resume does not refill counters or revive
old accepted submissions.

`heartbeat_reported` records review of an exact accepted batch by its owning
integrator; it is not `matrix_reported`, `workflow_reported`, hearing or completion.
Accepted action narration stays in the same paired-human conversation even when
its actions consume/change offered sources. It retains the original native binding
and admission epoch, grants no Tribe publication, and uses existing canonical/audio
presentation. Pause stops new inference without erasing accepted narration.

The current source qualification is not receiving deployment or device acceptance.
DMK consolidation, Source review, assigned-task intake, Bitácora/Avatar handoff,
combined actual native delegation/recovery and real audio acceptance remain
separate full-roadmap work. No Instant/provider selection is implied.


The opt-in `python3 tests/heartbeat_native_io.py APP_BINARY NATIVE_APP_SERVER`
qualifies the real wrapper/controller/store and real Core against a finite local
Responses stand-in, with Telegram disabled and no real provider account. It
materializes test-only worker contexts through the supported native API, lets the
wrapper create the integrating thread with its actual dynamic-tool profile, and
uses explicit final-answer phases. It covers the first useful bounded request,
canonical source read/review, reserved workflow child, recurrence, an active
provider request held during exact owner pause, and ordinary contact afterward
without replenishing the account. It owns/terminates its temporary servers and
state; this is not a live model, phone or receiving deployment acceptance.


Known-unsent attention steps use the existing `workflow_advance` and exact current
workflow revision. An `admission_attention_required` heartbeat offer points to the
owned workflow status. The integrator may then recover that same instruction only
when its prior exclusive execution has an exact native `not_submitted` receipt
with no physical turn, matching actor/source and a live original attention owner.
A retained label alone, paused/retired authority, changed predecessor or uncertain/
accepted/queued instruction never permits this recovery. It preserves the original
plan, scope and instruction identity through the existing recovery/dispatch path;
a fresh worker conservatively reserves another execution from the original account.
There is no refund, refill, replacement UUID or separate retry timer.

The actual-Core fixture's `--busy` variant holds ordinary native work on the
selected worker. Atomic admission refuses the first delegated attempt before
provider work; after release, a later finite heartbeat reads the retained status
and recovers that exact step. It also qualifies recurrence, exact pause and
ordinary contact afterward. Whole-journey local HTTP observations include setup
and ordinary work; conservative resource reservations are recorded separately.

### Selected owner reports in the same finite producer

The optional `reports` array on the existing producer contract selects up to eight
owner-readable JSON reports: an `id` (up to64 ASCII letters/digits/underscore/hyphen),
an absolute local `path`, and one to16 exact JSON `pointers`. It launches no
command, provider, poller or second queue. Default is empty, preserving prior
contracts. Use the existing owning producer's maintained report, not a copied
conversation or another being's private memory. Receiving permissions remain
real: an inaccessible root-owned report stays unavailable until its owning
operator supplies the narrow authorized projection; reading metadata does not
justify broad directory access.

This is the shared seam for SourceReview offers, DMK worker/consolidation state,
authorized activity and editorial intake evidence. Select stable meaningful
fields; exclude changing timestamps/run counters when they alone should not
wake the integrator. For example, selected SourceReview `/offers`,
`/local_candidates`, `/unavailable` retain their native source identities; DMK
`/state`, `/budget_exhausted`, `/phases` report existing work without launching
capture/consolidation or replenishing its exhausted allowance. These are example
fields, not installed receiver bindings. No report implies signed native Source
trust, species membership, an adoption decision or publication authority.

Each finite held-lease check reads at most256KiB per regular report, selecting
at most64KiB of JSON fields. Invalid/missing/unreadable/oversized reports become
an explicit stable unavailable observation. Changes to selected values determine
the revision; clock-only changes outside the selection stay quiet. A selected
field holding incidents (a list or map whose every entry has an `incident_id`)
contributes only its incident set: producer, incident ID, processing state and
severity. Rewording an open incident, its producer revision counter, clocks,
delivery acceptance and list order offer nothing new; a new incident, a state or
severity change and a resolution do. The reader still returns the current text. Matrix,
workflow and report lanes share the existing four-offer/16KiB batch. Reports
consume the same check/cursor/receipt capacities and conserved execution account.
No-news is model-free. Pause prevents new observation; retained exact source
reads remain available to ordinary human-directed work.

Offers contain only report identity, state, revision and the `heartbeat_source`
reader. Supply the enclosing `return_id`, offered `source` ID, exact `revision`
and optional character `offset`; the reader returns at most12000characters and
an exact continuation. It checks the current integrator/native/entry epoch and
that this report/revision was actually offered. It reads only selected fields,
never accepts a path from the caller, and refuses changed revisions. Report paths
and unselected fields are omitted from offers/source text. Review uses the same
`heartbeat_reported`, separate from source adoption and task completion. A changed
known-unsent report batch retires; an accepted narration remains visible under
its original source authority.

This extends observation only. Shared pause/accounting for selected DMK/editorial
side effects, new signed-inbox intake and actual receiving learning/Bitácora/voice
acceptance remain required for Nicolas's combined stack candidate. Existing
independent SourceReview/DMK jobs keep their original finite contracts; they are
not silently reset or claimed controlled by heartbeat pause. The candidate remains
OFF until the combined design is qualified. The opt-in native fixture additionally
accepts `--native-cli` for a complete packaged Codex entrypoint and `--reports`
for exact report-source delivery through the real controller.


### Messaging-first activation lanes (prepared,6November2026)

The same persisted heartbeat owner control now has `lanes` in status. Missing
lane records default paused. Global resume opens the overall fence; it does not
select a lane. Owner console `heartbeat pause-lane messaging` and
`heartbeat resume-lane messaging LANE_GENERATION` use the same handler as
`heartbeat_control` with `action: pause_lane`/`resume_lane`, typed `lane`, and the
exact inspected lane `generation` for resume. Global `pause` remains one step.
There is one control record, producer, finite resource account and native-return
journal, not a scheduler or budget per lane. Resume never resets consumption,
expiry, cursors or unknown outcomes.

Implemented lane selectors are `messaging` (selected Matrix inbox and reply
sources), `workflow_returns`, `reports` (the explicitly selected metadata reports)
and `session_progress`. `sensory`, `issues`, `tasks` and `bitacora` are explicit
unsupported/paused options; resume refuses until their mechanisms are implemented.
The first receiving activation must select ONLY `messaging`; leave all others off.
The finite producer source contract still narrows which sources are available.
A control being enabled does not authorize an unconfigured source or publication.

Each check and reserved return carries a typed lane/generation fence; each batch
contains one activation lane. A round-robin cursor selects configured enabled
lanes without mixing cancellation ownership. Messaging can combine its inbox and
reply offers. A lane pause invalidates late source pages and unsubmitted work at
existing admission/provider boundaries, then claims interruption only for its exact
owned executions and descendants. Other lane changes do not invalidate that
check or cancel unrelated work. Human-transferred turns remain human-owned;
unknown native outcomes stay retained and cannot be replayed on resume. Source
content/revision remains immutable: lane ownership is separate server metadata.

Old control records remain readable with all lanes paused. Old unstamped attention
is retained for inspection/narration but cannot acquire new lane admission by
inference from a source string. Once lane fields are persisted, retain a compatible
native reader on rollback; an older strict Control reader cannot parse them.
Receiving selection must preserve the current hold/workspace-compatible native
composition and current web/voice changes, rather than deploy the entire older
PR590 branch. The Core idle-admission dependency and real receiving model/action/
response/common-pause acceptance remain separate unfinished steps. Source tests
are not receiving activation, peer uptake or human audio acceptance.

## Integradora on Claude Code Mode (2026-12-05)

The plan is in [general-conversation-cutover.md](general-conversation-cutover.md); nothing has been cut over. The integrator layer is in #1288 and #1289; #1290 adds the fresh-Integradora preparation.

| Acceptance | Result |
|---|---|
| Mail opened by the wrong session, handed to the right one (no loss, both can read it) | pending: live attributed test after cut-over |
| Human-message priority: 3 queued requests + 1 human message, one measured run | pending: live measured run after cut-over |
| Boot checklist B1–B12 against the fresh Integradora | pending |

## Gateway release train gateway-2026.12.08.7 (2026-12-08)

Human-requested train, deployed with daimon-deploy and the deploy canary enabled.
`gateway-2026.12.08.7` (master f2c0baad) serves; `gateway-2026.12.08.4` is the
rollback. The canary verified after selection and at the end of the watch.
The dashboard projection with the confirmed-only global Stop (#1403) was selected
before the Gateway.

| Item | State |
|---|---|
| #1405, #1415, #1416 canary topic reuse on a storeless Goose slot | live; canary verified twice |
| #1407 watch owner-control retry, rollback retry and truthful links | live; the automatic rollback of `.5` and `.6` worked |
| #1406 conformance and question-answer expectations (409 `not_submitted`) | merged |
| #1403 global Stop needs an explicit human (dashboard + Gateway) | live; bare `all` refusal covered by `tests/stopping_io.py` and the Rust guard tests |
| #1401 quiet notices, #1402 topic targets and ✍ receipts | live |
| #1404 Sabios bounded full tools (config applied in the same deploy) | live |
| #1333 images, files and voice to the Claude-served general | live |
| #1408 self-amending quote context | live; the held 06:08Z original had already been delivered once as late context and is never redelivered |
| #1410 steer human originals into any running turn; encargos visible | live |
| #1411 owner retire control for an unsent original | live |
| #1412 typed stop order interrupts the topic's turn | live |
| #1413 Claude-served general keeps coordination powers | live |

Pending live evidence (needs real human messages, none fabricated): a web original
with an image accepted by the general, a ✍ reaction on a real message, and a human
message to a topic busy with an encargo answered within about one tool step.

## Topic-to-topic requests and two-stage receipts (2026-12-08)

Paired human request, 2026-12-08: any owned topic can write to any other owned
topic, and the receipt shows when the model actually has the message.

| Item | Source | Receiving |
|---|---|---|
| `targets` operation and compact `destinations` in every topic session's controller capabilities (visible handoff unchanged) | done, `session_requests_io.py` | pending: live topic → topic and back |
| Telegram stage one 👀 (Gateway received), stage two ✍ (native acceptance, every harness) | done, store trigger tests | pending: observed in a Codex, Claude console and portable topic |
| Web bubble receipt (✓ received, ✍ model working) from integrator stream native acceptance | done, `session_workspace_stream_ui.js` | pending: dashboard deploy |

