# Continue a Claude topic after a subscription limit

Gateway already retains structured Claude subscription-window and reset
evidence. Before native work, a definitive refusal is recorded as rejected.
After native acceptance, a quota failure leaves the original and any unresolved
effects unconfirmed. Keep the two cases observable. A provider quota notice is
an operational status that belongs beside the original, outside assistant
history. Project that status at most once per topic and quota window through
the existing publication receipt. Direct paired Telegram topics with an exact
future reset now use that durable notice reservation. Identical later reports
from the same topic and window reuse it. A lost acknowledgment stays uncertain
through the ordinary publication writer. Web originals keep their existing
per-input status. The one-time continuation remains separate from this notice.

## Receiving contract

The Gateway due-work driver can continue explicitly selected direct Claude
work topics after an independently observed reset. Selection defaults to empty.
Set `claude_quota_resume_topics` under `[interaction]` to a list of chosen
existing topics, or to `"all"` for every Claude-routed work topic of the
profile. A list never selects the integrating entry. With `"all"`, a
Claude-served general conversation (`general_harness = "claude"`) gets the
same continuation: its newest original refused before any work in a five-hour
or weekly window is readmitted once, on the same native session at the quota
boundary, after a model-free observation shows room again (at most four, five
minutes apart, within a day of the reset). A later original, a second refusal
or uncertain work is never continued. Before the reset, the same original
continues once on another pool slot when the broker's `claude-pool-decision/v1`
names a transfer target whose room a model-free probe verifies (every five
minutes until the reset); the worker moves the session when it resumes it.
A Codex-served general waits for Codex and is never answered through Claude
([provider-quota.md](provider-quota.md#the-general-conversation-on-codex)). This uses
the existing recovery driver and interval. Codex goal
recovery keeps its independent `goal_recovery.enabled` setting.
The first route requires the adapter's exact no-work terminal receipt, a pinned
session, and a supported five-hour or account-wide weekly window. Uncertain
external work, attachments, commands, provider-specific windows and historical
cuts without a captured profile do not enter automatic task recovery.
The drive makes at most four model-free observations per cut after the reset,
with five minutes between samples and a one-day expiry after reset. Before the
reset, when the owner enabled pool failover, it verifies the pool broker's
versioned quota decision every five minutes until the reset. It reads each
chosen slot's `/usage` in turn, for at most seven slots. It claims the
continuation as soon as the decision's target verifies room. See
[Quota decision](claude-credential-pool.md#quota-decision). It observes at most one account
per existing tick.
It is owned by the exact enrolled Claude topic and the retained authorization
for the interrupted work. It keeps the original instruction and execution
identities, provider account and model, observed reset and hold/generation
revision. The due time comes from structured provider evidence. A missing
reset stays visible without scheduling an inferred time.

At the due time, read the selected subscription's availability without
inference. A scheduling timestamp alone establishes no capacity. Claim the
one continuation conditionally against the same current authorization,
topic binding, available native writer, later instructions, Stop and
maintenance. Pause or cancel the pending continuation on an explicit hold.
A newer human turn that continues the work supersedes the deferred intent.
An expired lease or unknown native submission never creates another attempt.

Resume the pinned Claude native session only when the same resolved owner scope,
provider profile and prepared native target still qualify. If that session is
unavailable, record the failed exact attempt. A compatible signed manifest
update can change the worker's body manifest pin without changing the quota
profile. The quota pin still binds the worker command, subscription, body,
incarnation and all other selected profile settings. Live execution separately
verifies the current signed authority. Older quota receipts keep their original
exact profile requirement. Start only a continuation of the retained task. Keep user inputs already accepted, unresolved effects
and canonical returns attached to their original receipts. Keep other queued
originals and attributed returns in their existing ordered admission lane.

The caller can observe scheduled, claimed, native-accepted and finished states
through the retained interaction receipt. Durable state survives Gateway
restart. There is no additional scheduler, provider account, goal engine or
background poller. One authorized continuation per quota event defines the
inference bound. Keep the operation until its ordinary interaction journal
retention, with the source and attempt available to the existing status path.

A turn that accepted its original, did native work and then ended on a quota
terminal is not continued automatically: its effects are unconfirmed. It is
still a safe resume point. The next original in that topic resumes the same
native session at the quota boundary, where the account pool may move it to
another slot with room. This holds for every Claude topic, selected or not.

When the worker holds a human original before writing it, because no account
has room for the pinned session (`claude_pinned_subscription_unavailable`,
`claude_subscription_pool_unavailable`), only the account that started the
session may continue it and it has no room (`claude_owner_subscription_unavailable`)
or the move to it is not allowed now (`claude_owner_move_unavailable`), a move's
continuity is not proven (`claude_pinned_subscription_scope_unavailable`, which is
not a lack of quota), a move found its console's end unconfirmed
(`console_stop_unconfirmed`), or the console is busy or waiting (`console_quota_menu`, `console_writer_busy`,
`console_workspace_busy`, `console_permission_waiting`), Gateway keeps the
reason with the retained original and tells the human once, in the configured
`telegram.human_request_language`, that the message is saved and why it waits.
Retries of the same original stay silent.

## Muse topics

Muse uses the same receipts with its own worker evidence. A Meta
`Subscription quota exhausted` 429 whose durable run shows no model step, no
tool effect and no item besides the user message is a bound refusal before
work: the original is rejected, not uncertain, and the human hears once per
topic and window, in their language, when Muse is available again. Select
topics with `muse_quota_resume_topics` (a list or `"all"`, never the
integrating entry). After the reset, the recovery tick observes the pinned
Muse profile's subscription and claims one `quota_recovery` turn that quotes
every refused original of that window as history. A refusal after work stays
uncertain and is not continued automatically. See
[the Muse adapter](../adapters/muse/README.md#subscription-quota).

## Antigravity topics

Antigravity topics served by the agy CLI use the same receipts. A quota refusal
of a prompt that carried no native activity is a bound refusal before work; its
reset comes from the refusal or from the account's model-free
`agy usage --json`. Select topics with `antigravity_quota_resume_topics` (a
list or `"all"`, never the integrating entry). After the reset, the recovery
tick observes the pinned agy worker profile's model group and claims one
`quota_recovery` turn that quotes the refused original as history. A refusal
after any native activity stays uncertain and is not continued automatically.
See [the ACP adapter](../adapters/acp/README.md#quota-refusals-in-an-antigravity-topic).

## Persistent console topics

A topic selected for the persistent interactive console reports the same
typed boundary as the SDK worker. The console writes a native refusal as a
synthetic assistant row with the `rate_limit` error and the provider's
structured window and reset. The console worker reports it as
`subscription_limited` instead of returning the refusal text as an answer.
It is bound for resumption only when the refusal answers the Gateway original
directly, with no model work and no submitted correction in between. Claude's
own armed countdown does not unbind it: the bound refusal lets Gateway's quota
recovery move the session to an account with headroom before the reset (the
worker cancels the countdown first), and a continuation that arrives while the
countdown is armed or after it ran submits nothing.

The living console also schedules its own continuation at the reset. When the
Gateway continuation arrives, the worker first reads the native transcript.
If the session already worked after its last refusal, or is working now, it
submits nothing (`console_native_continued_after_quota` or
`console_native_active_after_quota`), and the forwarder delivers the native
reply. Otherwise the original is pasted again with the shared resume context.
Background agents whose last reply was a quota refusal are listed by agent ID,
so the session can resume them with `SendMessage` instead of starting that
work again. A console restart loses the native timer, but not the Gateway
continuation.

## SDK topics and background agents

A quota continuation served by the SDK worker resumes background agents the
same way. When the session runs with the native tool catalog (the only
catalog that can start background agents; its `claude_code` preset also
provides `SendMessage`), the worker reads the session's `subagents`
directory and lists, by agent ID, those whose last reply was a quota refusal.
The resume context asks the session to continue the ones still needed with
`SendMessage` instead of starting that work again. A restricted tool set
lists none.

## Account pool slots

With the account pool, each native session is pinned to one slot, which can
be a different subscription from the SDK owner profile's account. Capacity
for a continuation is read for the slot pinned to the quota-cut session,
never for the profile account. This applies to the reset check, to arming
a historical cut and to held quota boundaries.

When the owner enabled failover (`"failover": true` in the pool file), the
driver does not wait for the reset. Before the reset it checks, at most four
times per cut and five minutes apart, whether the pool would offer the
session another slot. The pool offers a slot only when the pinned slot is
limited, the other slot has headroom and its login verifies. The check also
needs that slot's own reading to show room in the same window. If both
hold, the driver claims the one continuation early. The worker then makes
its ordinary failover move. It proves the retained scope under the pinned
slot, copies the history and resumes the same native session on the new
slot. The receipt records `quota_recovery.failover`. If the move is refused,
the input stays not submitted and nothing is replayed. Explicit owner arms
keep waiting for their verified reset. The probe pins and moves nothing.

## Owner selection for a historical cut

For an explicitly authorized continuation limited to reading retained helper
returns, the owner can use
`--control CONFIG quota arm INSTRUCTION AUTHORIZATION_UPDATE COMPLETED_LOCAL_TURN RETURN_IDS`.
Use the definitive quota refusal as `INSTRUCTION`, the exact paired human
Telegram update authorizing this selection, the completed local turn that
establishes the native pin, and one to four comma-separated local request IDs
owned by the topic. The journal requires an accepted but uncertain interruption
on the completed turn's native session with matching quota evidence. The quota
refusal can refer to a different native session in the same receiving scope.
It establishes the quota window only.

Arming verifies that the current selected account still reports that exact
window exhausted. Its receipt is distinct from native admission. After reset
the existing driver verifies availability and claims one attributed turn with
the explicitly pinned Claude session and scope. That turn reads the selected
returns and can report incorporation. It never submits either original or
falls back to a new session. A newer direct human original or a changed
generation prevents the admission.

## Acceptance

Use the normal owner and worker writers. Qualify the real adapter protocol
with a synthetic quota response before native acceptance and after partial
work. Verify exactly one notice and one admitted continuation across reset,
including restart, a new human turn at reset, selected binding change, held
work and ambiguous ACK. Check that completed helper answers remain readable
while the caller cannot run. Then observe the first real provider-bound
continuation on the selected paired Claude receiver with its existing model
and account. Source or fixture evidence alone is not operational adoption.

A released console can also report `console_native_goal_unverified` after a
local goal command timed out at an idle prompt. The local owner can run
`input reconcile-claude-console-goal INSTRUCTION_UUID` to verify the exact
retired attempt and release the resume fence for future inputs. The original
goal's result remains uncertain. The command neither repeats it nor changes
the native goal.

For a collector reaped after an exact targeted abort with only a committed
preparation and no steer writes, use the owner control
`input reconcile-claude-aborted-collector INSTRUCTION_UUID`. The original
remains uncertain. The receipt permits distinct known-unsent inputs to use
the same native binding. Moving between accounts still requires a verified
copy of the latest session and a retired or idle native writer.

A new direct original from the paired human checks these exact recovery
receipts during ordinary Claude admission. It uses the same owner and native
binding checks as the operator control. With no matching evidence the
older effect stays uncertain and the new original stays retained. A signed
handoff or an automatic continuation cannot invoke this path.

For a released goal collector that timed out after native acceptance, the
same command requires a receipt for every submitted steer and a later
successful native `/goal` status read in the same session, body, scope and
topic generation. This permits later originals without settling the old
result or replaying the goal or steers. Recover separately verified unsent
Telegram originals in capture order using the existing owner recovery.

For a resident turn that has stalled, the owner socket accepts
`topics interrupt-turn THREAD_ID LOCAL_TURN_ID`. It targets the exact
running collector and reports whether it requested interruption. Check
the native terminal receipt separately. It does not alter native goals
or withdraw work on other topics.
