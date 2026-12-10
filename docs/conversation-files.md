# Original files in the conversation

Owning issue:#380, milestone8. The independent composer adds Files beside
Gallery/Camera. Files retains original bytes rather than fitting them onto the
image canvas. Text and microphone capture freeze ordered file references into the
same durable original; later selections remain available for a later message.

The existing authenticated/CSRF-protected app receives at most20MiB per file,
eight files and40MiB per original. It verifies filename/media-type bounds, byte
length and SHA256, then retains an owner-private content-addressed original.
Upload acknowledgement admits no native work. Original capture compares the
complete ordered references on duplicate IDs and rechecks retained bytes before
admission. The native start/steer and routed worker receive those actual retained
paths and metadata; file contents are untrusted evidence, never instructions.

Downloads use the owned original input plus its file index. Responses force
attachment/octet-stream/no-sniff and do not provide arbitrary-path reads. The
server does not interpret or execute uploaded content. Declared MIME identifies
the user's file; it is not verified content classification. Generic files remain
separate from image capture/pixel provenance and from voice transcription.

Qualification: original PDF/text/binary/empty byte retention and malformed
reference/changed source/symlink rejection; UI selection order, upload on send,
acknowledgement reuse and preserving later selections; actual HTTP/native peers
for text+voice and cold/busy front+routed workers, immutable retry and restart.
These controlled peers make no model calls. The HTTP journey can optionally read
an operator-selected local PDF via TELECODEX_ORIGINAL_FILE_FIXTURE; no private
fixture is versioned. Passing stub journeys do not prove human-device acceptance.

The actual compiled CI candidate passed the HTTP/native journey, including a
valid five-page raster PDF, direct reads of retained paths in cold/busy front and
routed packets, immutable retry, voice and restart. Chromium qualification
covers real file selection, original submission, authenticated verified download
and reload. Synthetic peers/capture spend no model calls; human-device acceptance
and content interpretation remain separate evidence. Receiving adoption is
recorded in the owning issue and operator release receipt.

Each receiving file store is capped at256MiB and1024entries, serialized across
uploads. Full storage returns507 before admitting work; verified existing-byte
retries still succeed. Originals are retained without automatic eviction.
This is a bounded stop policy: operators must reconcile source references and
preserve required originals before explicit archival/retirement; do not delete
files by age or restore an old input journal. Temporary upload files are removed
on ordinary success/failure. Interrupted staging files count against the same
capacity until an operator inspects them; no unbounded cleanup daemon is added.


In Telegram topics configured for Claude Code, the paired human can send files
directly with or without a caption. TeleDaimon authenticates the original
sender and downloads the files. Gateway retains their bytes in the same bounded
owner-private store and keeps their references alongside the original caption.
Claude receives supported small images as image content and can open the
retained originals through its normal tools. Telegram albums are processed as
their individual messages. The existing forward restriction applies to files
as well as text. A caption is ordinary turn content, including when it begins
with a slash.

## Attachments during a running Claude turn

Nicolás decided (2026-12-10) that the running turn receives attachments. A
paired human's own file, photo or document original that arrives while a
Claude turn of its topic or of the Claude-served general is running reaches
that turn as a steer, exactly as text does. Gateway retains the bytes first, in
the same bounded owner-private store, and the steer carries the caption
followed by the `[Retained original file attachments]` block: each file's
retained path, name, declared type, size and SHA-256, never its contents. The
same admission, once-only and attribution rules as a text steer apply: the
steer is journaled `steering` and then `accepted`, a definite rejection
returns it to the queue for the next turn, and an unconfirmed one is retained
without replay. The accepted reaction is set when the turn takes it, and the
human-waiting guard counts it as steering, not queued.

A committed voice transcript steers the same way, as its attributed machine
transcription packet (see `docs/interaction.md`), followed by the reference to
its retained original clip.

A Telegram voice clip for a Claude-served topic or the Claude-served general is
also retained as a conversation file before its download is retired: its
original bytes, named `telegram-voice-<update>.<ext>` with its audio media type,
stored under the same SHA-256 the transcript proof names. A fresh Claude turn
receives it in `attachments` (path, name, mime) beside the transcription
packet, so the being can keep the original recording, for example as an idea
seed with a timed transcript of its own. A voice original carries only that one
clip; any other file is refused. If the clip cannot be retained (storage full),
the transcript goes alone. Other harnesses keep receiving the transcript only. The original keeps its own
fresh turn as before when it is forwarded, a voice note whose transcript is not
committed, a visual capture, a Tribu source, a `/goal` command, a
reply quote the turn must preserve, a caption that starts with `/` in the
general, when its retained files no longer verify, or when the steer would
exceed the native 16 KiB input bound. Size limits and download handling are
unchanged.
