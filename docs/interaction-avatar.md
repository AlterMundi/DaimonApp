# Conversation companion

The ASCII avatar is deprecated. Conversation shows a neutral marker by default.
Set the dashboard option `conversation_legacy_avatar = true` to restore the
previous ASCII renderer and Avatar Workshop entry in standalone Conversation.
The setting affects presentation only. Existing definitions, selections and
access controls remain available to the retained implementation.

## Possible Holodeck portrait

Holodeck could provide a revisioned still render of its selected avatar. Resolve
it by the being's stable identity and authorize the render for the viewer using
the existing audience rules. Conversation can keep its neutral marker whenever
no authorized render exists. Which audiences should see it, and should the first
version be a still portrait or follow the live Holodeck render? This is a proposal.

## Retained ASCII implementation

The independent conversation separates a being's authored representation from
ordinary readable operational evidence. The installed Source fallback is an
original abstract interval field, inspired by the orb/hub and character-built
vocabulary inspected in Ani and Oliva's ASCII-Interfaces for Nexus (revision
`4e7d6c0092fb1bf4c6d8909ff1026a1642b35646`, MIT). No private case, media,
existing portrait or application logic was copied. The Source renderer adapts
the upstream per-character palette technique to inert DOM spans. The field and finite gestures live in
`dashboard/web/companion.js`; they do not define Source's identity or another
being's required form.

## Operational evidence

Local microphone permission, recording, finalization/upload and owned playback
supply their actual states. Muted source validation is not speaking. Receiver
activity uses `telecodex.interaction-activity/v1`, including the integrating entry
and current owned configured sources. Busy means receiver-observed activity,
not reasoning, incorporation, completion or a hardware effect. Current observer
attempts, retained transcription/routing phases and native questions have separate
indicators; several may coexist.

Receiver indications expire after 20 seconds without a successful observation.
Missing/old receiver fields are unknown rather than idle; failed connections clear
live-work claims. Local capture/playback remain independent. Artistic response
expressions remain visible while other sessions work; a generic busy pose must
not suppress them. Capture, speaking and a current question can temporarily take
precedence, then settle back to the selected resting expression.

## Response choices and finite motion

Use the stable controller's `companion_hint` capability within the existing
response cycle, including supported warm-thread terminal fallback. There is no
separate animation model or inference/frame loop. Inspect current capabilities
instead of assuming a fixed vocabulary.

Without a selected pack the fallback accepts `wave`, `nod` or `none` and its
finite resting names. Its reply gesture lasts 850 ms; the interval field also
plays a twelve-frame 960 ms authored glyph transition on a meaningful local pose
change, then settles to its selected frame. Stable repeated evidence does not
restart that sequence. Repeated metadata, historical
loading, older answers and progress do not restart a reply gesture. Hidden pages
and reduced motion cancel animation; unchanged evidence does not rebuild the
screen-reader activity region.

A choice binds the actual receiver-owned local execution and native thread/turn,
never caller-selected identity. One immutable registration is retained per turn;
identical retries observe it, while changed choices, expired callbacks, wrong
ownership/binding and already recorded final output are refused. Only that
turn's returned final source carries its hint. Hints contain no message text,
paths, code, operational labels or authority.

## Per-being packs and clients

The optional `interaction.expression_pack` table uses the portable
`daimon.ascii-expression/v1` fields (nested TOML corresponding to JSON), validated
and selected with the receiving generation. Each being may choose abstract,
figurative, stable or changing forms and its own expression names. No model asset
path or executable renderer is accepted. Omission selects the installed fallback;
`tests/fixtures/source-intervals.json` is an explicit example, not every being's
default.

Capabilities and authenticated presentation expose the exact selected catalog,
SHA-256, pack ID and revision. A pack hint requires those references, `gesture:
play | none` and an expression from that vocabulary. Changed catalog bytes cannot
reuse a previous hint merely by retaining version labels.

The app chooses its client default and fits complete variants using actual
monospace metrics; captions wrap rather than clipping the artwork. If no variant
fits, its accessible description remains. Finite frames settle at the first frame
and stop on reset, hidden page or reduced motion. Terminal and Telegram defaults
are independent; the shared `ascii-expression` skill renders them explicitly.
This adapter does not automatically project art into CLI/Telegram or pretend to
know a Telegram phone's viewport.

## Qualification

`tests/companion_ui.js` covers concurrent/stale evidence, capture independence,
response expressions during parallel work, duplicate/old hints, independent packs,
content fingerprints, whole-composition fallback and motion lifecycle. Store and
warm-thread process cases cover ownership, native turn and receiving-instance
fences. Browser qualification inspects actual fonts, populated desktop/phone
layout, independent read-only inspection and the served asset revision.

The UI has receiving adoption evidence, but that is separate from human aesthetic
acceptance. Q17/Q18/V07 in `interaction-qualification.md` retain the complete
integration and actual-device boundaries; do not turn old development checkpoints
or source-only tests into claims of perceived expressions or delight.

The Source app also has a continuous local ambient layer, separate from finite
response gestures and their selected resting expression. While reply audio plays,
its glyph sequence continues at160ms per frame. Otherwise the observed activity
and the existing Beacon state snapshot shape a slower cycle. Fitting static pack
variants remain static. Hidden pages and reduced motion stop these timers;
unchanged observations preserve phase. Stale source state returns to the baseline
rhythm without claiming continued work. The existing chat refresh reads the same
bounded observer metadata even when sound is off; it does not start audio,
native work, inference or another polling loop.

The Source field uses counter-rotating character orbits, inward listening marks,
travelling speaking waves and a per-glyph cyan/lilac/gold palette. Geometry changes
through twelve locally computed frames rather than replacing dots in one fixed
picture. These colors and shapes belong to Source's fallback; selected per-being
packs keep their own authored text. Rendering creates inert text nodes and spans,
never HTML from a model. The same reduced-motion and hidden-page controls apply.
