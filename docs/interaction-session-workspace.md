# Session workspace

The collapsible rail is the normal owner-scoped navigation and audio-filter
surface (#602–#605). It reuses the observer, retained Conversation inputs,
current native session bindings and existing device-local Mute/Solo preferences.
Opening a conversation or technical view performs read-only I/O; it does not
start a native/model process, enroll a router target or acknowledge work.

The integrating conversation is always visible first, ahead of active workers and
recent sessions. Its menu label uses the existing owner-selected daimon display
name (fallback `Daimon`). This is presentation only: native titles, IDs, history,
audio keys and destinations remain unchanged.

Human-facing language calls the integrating entry "our general conversation",
"the general conversation" or "our conversation". Other task conversations are
the same daimon carrying out different work. Heartbeat context is intended for
that shared dialogue; its delivery must still be observed. Distinct daimons keep
their own identities and paired conversations. This language does not merge
histories, grants, destinations or pending work.

## Input and navigation

- No pin sends new input to the integrating Conversation. A pin selects a current
  owned session through its native-issued `session:ID` source and revision.
- Clicking a session name opens its conversation and focuses the existing
  composer. New input targets that conversation while it is open. The explicit
  pin remains independent. Back restores the ordinary timeline and its pinned
  destination, if any.
- An owned portable topic can expose its conversation and audio filter without
  offering a direct input destination. Opening it labels the view explicitly
  and keeps the draft from being sent to another session.
- An Antigravity topic created with an owner-selected profile also offers a
  direct input destination. The reference is bound to the owned topic
  generation, profile and admission epoch. It can be used before a native
  session exists and does not change when the worker resumes that topic.
- Audio in a single-conversation view follows that session and its mute setting.
  Leaving the view restores the existing mix without replaying skipped updates.
  The soundscape quiets while the single conversation is open.
- The message bubble freezes the latest retained assistant message, using
  `session:ID/ROW` with a revision bound to the destination and exact immutable
  native message. The integrating Conversation uses its existing contextual
  `native:ROW` reference instead. New messages do not retarget a clicked reply.
- One-shot replies take precedence over the default target. Text freezes its
  target before asynchronous image/file preparation; ordinary voice freezes it
  before microphone permission. A later navigation or pin change cannot mutate
  the original, retry or recorded question scope. A stale pin is refused without
  silently falling back to integration.
- Direct text/ordinary voice use the existing original journal and worker
  admission/start/steer path, including busy workers, without an integrating
  model turn. Avatar remains independent of this default target.

The client saves only bounded, binding-scoped pin and view identifiers. It
resolves fresh destination references from the authorized inventory after
reload. Back preserves the composer draft and any already frozen recording.
Audio filters retain
only their existing binding-scoped preferences. Per-update compact Mute/Solo controls remain beside update titles and share
the same audio preferences as the menu. Their pin control resolves only through
the current authorized complete inventory, matching an exact target key or the
integrating entry; unknown or ambiguous destinations remain unavailable. No
label matching or second pin store is used. Reset remains in the menu when the
workspace is available, with per-update fallback Reset otherwise. The destination
line highlights its unpin control while an explicit pin is active.

## Status and permissions

A saved message waiting in the delivery queue shows its status on the message
itself. An unresolved send that needs attention can still show a composer
notice. The composer message notice can be dismissed locally. A refresh of the same
message and status keeps it closed. A new message or a changed status can show
a new notice. The message's own status check remains available in the history.
Dismissing the notice does not send or withdraw the message.

The authorized inventory retains all owned sessions within the existing 512-session
bound. What Gateway says is running never refuses the list: broken, its rows say
that their state is unknown. The rail shows sessions active within24hours, with fresh running/tool/active-
goal sessions first, then recent conversation activity. A fresh currently working
session counts as active now even if its last conversational message is older.
An old hidden row does not clear an explicit pin, recording or draft. Observer
refresh time alone never qualifies an idle session as recent. Existing
fresh observer facts show work, tools, active/blocked goals and human action.
Stale/unknown facts are explicit and color is accompanied by text/icons.
Gateway resolves portable status from both operator-configured routes and
owner-selected profiles retained when a topic was created.
`result_available` means a retained final assistant message exists in that current
native session. The rail clears its Result available label when the exact current
result comes into view in the ordinary session conversation. A new final result
brings the label back. The other session statuses continue to follow the observer.
The browser keeps only a bounded set of binding-scoped result identifiers. This
display preference does not send a read receipt or acknowledge any pending work.

Both workspace metadata and selected history require the existing explicit
`workspace_access` grant for restricted shared-Home/Companion devices. Monitors
remain denied. Native ownership, current generation and stop/admission epochs
are revalidated on capture and dispatch. A grant loss removes selected history
and blocks new direct input, while keeping the ordinary integrating Conversation
and draft available. It does not sign out the entire app or replay originals.
An older compatible listener can expose metadata without pin references.

## Selected native history

`GET /api/interaction/sessions/{opaque_id}` reads only the selected owned native
root. It resolves the current native index, confines the regular rollout to its
sessions root, checks the file header/native identity, and rechecks actor, config
and session binding after I/O. No client path, descendant traversal, model RPC,
transcript corpus, persistent browser history or independent poller is added.
Existing Conversation refresh events refresh the selected view.

Opening a session defaults to the Conversation layout. Its retained inputs and
assistant messages use Conversation styling and Markdown, with the composer
fixed below the message pane. Routed human input uses the exact retained
original for that instruction, owned session and human. Internal relay
context and unresolved or session-authored packets stay in Raw.
The ordinary view also omits the trailing Telecodex result declaration from
assistant replies. Raw retains the original answer and declaration verbatim.
Scrolling to the edges reads earlier or newer history without separate paging
buttons. Keyboard, wheel and touch gestures also work on a short page.
The selected topic's window moves only when the reader nears its edge. Messages
added or removed above or below keep the message in view where it was, and the
browser's scroll anchoring holds it while content above it changes size. New
messages scroll the view only while the reader is at the latest one; a scroll
up stops following until the reader returns to the end. A status line never
appears above messages that are already shown.
**Input** identifies the harness role.
**Raw** toggles the retained technical view with harness envelopes, available
tool calls and outputs, and exposed reasoning summaries. The toggle keeps the
selected session, input pin and draft. Opening another session resets to the
Conversation layout. Both views exclude private assistant analysis, encrypted
reasoning and developer/system messages.

Reads use a 1-MiB target window (plus at most one crossing record), at most
80 exposed records, a 2-MiB hard record bound and a 512-KiB response budget.
Initial/backward pages retain the latest fitting events; forward pages retain
ordered deltas, so opening a view does not start behind an old event backlog. Text parts contain at most 16,000 Unicode
characters and retain stable event identity. Continuations require the exact
file revision and complete record boundary. Appends preserve the revision;
file replacement/truncation refuses the old cursor. An incomplete final record
stays behind the cursor until its newline arrives. Oversized records refuse
explicitly instead of producing a non-progressing clipped cursor.

The client retains at most 240 event nodes and 4 Mi UTF-16 code units of displayed
content, with bounded text continuation. Older removed events remain in native
history and can be paged again. Switching session/view, losing the grant or
resetting the binding clears this window. The shared adaptive header reacts to
intentional scroll in either conversation view, never programmatic follow alone.

For an active portable topic, the selected Conversation reads completed human
exchanges from the existing Gateway journal, scoped to the actual harness,
owner and current logical generation. It includes ordinary Claude replies that
were also returned to the general conversation. Portable Raw currently exposes
the same exchanges as the ordinary view. An explicitly selected work report appears as an assistant message with no
synthetic user message. Other dependency inputs and results retain their frozen
audience in either mode.

## Qualification and receiving

- `tests/dashboard_session_view.py`: complete/partial append, replacement,
  symlink/cursor refusal, bounded long Unicode records and private-analysis
  exclusion.
- `tests/dashboard_sonic.py`: actual owner/grant/HTTP selected-history reads and
  revocation; no native process opened by observation.
- `tests/session_workspace_ui.js` and `tests/conversation_ui.js`: pin/expansion/
  Back, exact reply, old-history races, audio filters, grant loss, frozen text/
  voice targets during attachment preparation and stale-target refusal.
- `tests/session_workspace_http_io.py BINARY`: actual native listener/controller,
  SQLite and HTTP plus synthetic ASR/native peers. Text and recorded voice start/
  steer a busy unregistered worker without integrating work; exact latest-message
  replies retain their original source. This uses zero models.
- `tests/session_workspace_browser.js`: shipped shell/assets in Chromium with
  synthetic HTTP fixtures, desktop/mobile, draft preservation, text targeting,
  exposed technical events, grouped audio, header intent and grant-loss recovery.
  Set `PLAYWRIGHT_MODULE` to an existing installation and
  `QUALIFICATION_OUTPUT` to a new absolute directory. Its one server/browser
  close at completion; screenshots/report are limited to 4 MiB. No providers,
  private production transcripts, actual microphone or physical hearing claim.
- `tests/conversation_lost_access_browser.js`: the whole web page in Chromium
  when its access is lost. The page ends: it is emptied and loads again by its
  usual entrance, nothing asked before is read on or drawn, and the draft, the
  unconfirmed message and the stored recording come back. A 403 of the session
  list alone closes only that panel. `DASHBOARD_WEB` selects the assets.
- `tests/side_rail_layout_browser.js`: the standalone conversation's side-rail
  layout (layout study alternative 3, "Riel lateral") in Chromium with the
  shipped assets and synthetic fixtures at 390x844, 1366x736, 2560x1440 and
  3840x2160 (`QUALIFICATION_SIZES`), general and topic views: history share of
  the height, docked topic rail and its fold at 700 CSS px or wider, slide-in
  drawer and folded rail tools on narrower screens. `DASHBOARD_WEB` selects the
  assets so two checkouts can be compared; `QUALIFICATION_LANG` sets the locale.

Side-rail layout: a 48px command rail (sessions, Apps, For you, settings and the
reply-audio controls), one top bar with the identity, the selected topic, Raw
and the model label, and a one-row composer whose field grows with its text.
From 700 CSS px wide the topic list stays docked beside the conversation and
its toggle folds it; narrower screens fold the rail tools behind *More tools*
and open the topics as a drawer below the top bar. The destination is named in
the top bar and the field's placeholder (`Reply in <topic>…`, Spanish when the
browser language is Spanish). Hosted surfaces and the legacy avatar keep their
previous frames.

Source qualification is separate from receiving adoption. The receiving native
composition must preserve its current heartbeat/continuity features, and the
browser must have its actual selected workspace grant before this becomes a
usable feature. Real device/voice, repeated continuity, useful latency and the
broader roadmap remain required acceptance; tests do not close those obligations.


Receiving checkpoint —5November2026: workspace613 is selected with the separately
qualified phone614/615 fixes, native590-compatible sourceb5d300a9 and
UIb7092302eace. The explicit shared-Home owner workspace grant is enabled; this
does not alter Companion/monitor grants or enroll another user. Combined native
all-feature568 tests (one ignored), clippy, exact staged text/recorded-ASR voice,
archive-hold/restart and desktop/mobile Chromium journeys passed. Actual owner
metadata and public assets were observed after adoption, preserving live
collectors, Core, goals and all other settings. Human browser/device acceptance
remains pending. Retain the compatible native workspace/hold reader on web
rollback; old strict readers are not a rollback for held originals. Exact
selection, rollback and remaining acceptance live in the Shared Resources
Interaction receiving guide and the receiving owner's local operations record.

The compact session toolbar sits below the reading area, immediately above the
writing field. The menu, destination and minimal notice indicator share one
compact row across the dock, including above the left audio controls. Its menu
opens upward within the reading area on desktop and mobile. Long destination
labels stay on one line with their full text available to assistive technology
and through the tooltip. The writing line spans the full composer width above
attachment, microphone and Send controls; notices remain in the upward popover
without expanding the input or changing its draft. Compact-header mode also hides the pending/status lane; reverse scrolling
restores it without changing its content or pending tasks.

The routing monitor and its graph are retired from Conversation. The
`conversation-under-the-hood` tag preserves the previous implementation and
the existing receiver still owns the retained routing evidence.

Session rows use one compact line for the title and four borderless reply, pin,
mute and solo controls, followed by the readable status. Each control has a
44px touch target in the authored HUD (28px in the inherited compact style)
and an 18px icon. Long
titles truncate visually while retaining their full accessible name and tooltip.
Pressed controls and keyboard focus remain visible; the menu stays anchored
above the composer without changing its draft or selected input target.

Choosing a pin or an exact-message reply collapses the menu. Pin selection
returns keyboard focus to the menu toggle; reply uses the existing composer
focus without changing the frozen message reference. Mute and Solo keep the
menu open. When any audio filter is active, Reset appears in the menu header
aligned above the controls; clearing filters hides it again. The collapsed
destination toolbar shares its row with the existing notice indicator.

Selected-history failures retain an explicit Retry reading action. A changed
file gets one fresh read immediately; persistent conflicts cannot loop. Existing
workspace refresh events can recover a failed initial read after at least5seconds,
without a new timer or background reader. The existing20second API deadline still
bounds each request. Reading recovery preserves the composer, frozen target and
access checks; it never resends input or starts work.

An oversized record no longer makes the complete conversation unavailable.
The bounded reader skips its preview and keeps subsequent readable messages.
`before_scan`/`after_scan` mark byte cursors inside an oversized record; the next
same-revision `before`/`after` request carries `scan=true` and aligns at a real
newline before parsing. Each scan makes bounded progress, never decodes a JSON
fragment as a message and still excludes private analysis. Earlier navigation
can cross a large record without loading it; original files remain read-only.
Opening/refreshing the6November VisorX view reproduced the old read-bound failure;
generic409 wording incorrectly called it a changed conversation. Retrying the
unchanged record could not fix that parser failure.

## Metadata refresh recovery

A failed workspace metadata refresh preserves the exact input destination and
draft. `Retry status` reads metadata again, and opening the session menu uses the
same refresh path. A transient failure gets one eight-second presentation grace:
a successful existing read cancels it, while a persistent failure appears inside
the composer's existing alert popover. Returning to a window does not flash a
full-width error or resize the writing field. The grace adds no request/retry;
binding reset and access loss cancel it. A successful refresh removes its
warning/retry control; grant loss retains the existing access-recovery behavior. These actions never submit
input, unpin a conversation or open a native model. The5November device warning
was not reproduced by the owner read (44sessions, destinations available); its
original network/server cause remains unknown. Do not equate this warning with
voice failure or claim a transient HTTP cause without a captured response.

## Receiver continuity and visibility preferences

The common client retains one bounded opaque local preference: binding, explicit
pin ID, opened view ID and all/recent filter. Fresh owner metadata supplies every
destination on reload; no transcript or authority token is persisted. Back restores
the prior pin. An unavailable saved target blocks capture instead of redirecting
input. Another binding ignores it. The ordinary default remains recent24hours;
`session_workspace.default_filter="all"` preserves a receiver-selected all-session
default. Either view is limited to the same authorized inventory. Browser focus,
pageshow and network return retry only remembered-access observation, never input.
This integrates the selected Eko1109321 navigation behavior while retaining the
current reply/Detail controls, metadata recovery and shared-auth semantics.


The saved-input reader uses the existing refresh cadence independently of
reply, question and playback reads. An unchanged message stays in place when
its status updates. Checking a saved message reports whether it is still
queued and uses the existing read-only input endpoint.

## Claude subscription limits

The session runtime reads the selected Claude subscription’s current five-hour
and weekly windows without submitting model work. The composer shows the
five-hour reset when that window is exhausted. A rejected native turn retains
the provider’s typed quota outcome with the original message and projects it
to both Conversation and Telegram. An exact refusal before any assistant work
does not hide the previous completed native session from continuation. Unknown
effects remain unresolved and no input is automatically resubmitted.
