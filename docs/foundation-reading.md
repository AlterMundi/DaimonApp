# Parallel foundation reading

The experimental Codex adapter starts the optional reader after the initial
native input receipt commits. The first native provider request does not wait
for the reader. Gateway only launches the reader when the same App Server
connection advertises `contextOnlySteer` at initialization. A legacy server
gets no reader invocation or context packet, even on a configured topic.
The reader sees the retained original, including a direct
Telegram original when Gateway can prove its exact native receipt. It does
not see the composed native prompt, history, or workspace checkpoint.

A nonempty reading can enter only that same active native turn, using the
Codex App Server `turn/steer` request with `contextOnly: true`, the exact
`expectedTurnId`, and an untrusted context item attributed to
`foundation_monk`. It has no human input or client user message ID. Stop,
maintenance, a changed binding, or a changed execution generation fence
admission. When the turn completes before sending the reading, Gateway retains
an attributed notice linked to that exact native turn. The existing owner
`topics notices` feed reads it with or without Telegram projection. A selected
Telegram projection can publish the same retained notice. Conversation shows
the 32 most recent eligible readings beneath their exact final replies in the
selected Codex topic. A refresh can add a reading to a reply already on screen.
Storage is limited to
one notice per originating turn (4 KiB of reading plus its label), deleted with
the original Gateway turn. The feed exposes only the current execution generation.
If native steering is definitely refused near completion, the reading stays
hidden until that turn completes and still owns its admission scope. A restart
can expose it through the owner feed when the existing direct-topic collector
proves completion of the exact turn from native history. Routed and Conversation
origins without an open collector keep the pending note hidden after a restart.
This recovery does not enqueue an additional Telegram send.
An unconfirmed native
acknowledgment is recorded and never retried. A blank reading is silent. Reader
failures and deadlines are recorded independently of the primary native turn.

The adapter is off unless the receiving owner selects internal topic row IDs
in `DAIMON_FOUNDATION_READER_TOPICS` and provides absolute paths in
`DAIMON_FOUNDATION_READER` and `MONK_STATE`. Use a dedicated Monk runtime
state directory. Gateway runs the selected command with `prelude`, bounded
to a 65-second process lifetime, 16 KiB input, 4 KiB output and at most eight
concurrent processes. It launches no recurring job. An absent or empty topic
selection disables the reader and the note projection. The Gateway publishes its
loaded topic selection as an empty or populated `foundation_reader_topics`
journal value for readback and the dashboard. Existing notes are retained.
The native turn never waits for Monk.

This branch qualifies the Gateway-to-Codex contract with a synthetic native
peer. Production canaries require the compatible App Server, Conversation
projection checks, and live evidence of provider
uptake. Claude Agent SDK live human steering is ineligible for Monk because
its provider request attributes that input to the human. Claude and the
other harness adapters remain on their static body guidance.
