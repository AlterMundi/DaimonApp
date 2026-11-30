# Gateway client API v1 proposal

One paired conversation binding, native input writer and retained history serve
DaimonApp web, hosted Conversation in Holodeck and TeleDaimon. Home owns its
resources and access decisions. Gateway owns topic selection and turn attribution.
Clients keep their draft and presentation state.

## First slice

1. Serve an authenticated, paged topic history and an SSE stream over that same
   projection. A page includes a high-water cursor. SSE resumes from that cursor
   or its last event ID. Use durable IDs scoped to the binding. Clients deduplicate
   by ID. If the cursor expired, return a typed resync response and load a new
   page. Bound each page, connection and catch-up buffer.
2. Add text and references to already admitted files through the existing
   original-input writer. The client allocates the original ID before preparation
   and sends the binding revision. An identical retry returns the existing
   receipt. A changed payload or retired write binding refuses. An interrupted
   HTTP response is resolved by reading the original receipt. Keep admission,
   native acceptance, completion and projection delivery distinct.
3. Migrate the standalone web Conversation first. Holodeck follows through its
   existing authenticated Conversation frame, retaining its situation attachment
   handshake. TeleDaimon maps its transport IDs into originals and stores its
   own delivery receipts. Keep voice, upload preparation and administrative
   controls on their existing routes for this slice.

Reuse existing shared sign-in and receiving identity. Browser clients use the
same-origin session and CSRF protection on writes. The TeleDaimon service uses
a scoped bearer in the Authorization header, limited to its receiving binding
and required operations. Resolve actor and permissions server-side per request
and invalidate live streams on revocation or binding replacement. Keep tokens
out of URLs, event data and logs.

Conformance runs all three adapters against one synthetic Gateway fixture.
Assert that history and stream expose the same ordered native items, that
reconnect and Gateway restart preserve IDs, and that a disconnected POST followed
by receipt lookup produces one original. Include own, wrong-binding, anonymous
and revoked clients, expired cursors, stale writes and a slow subscriber. A
Telegram echo cannot enter the native writer as a new human input.

### Owned browser API

The receiving dashboard exposes the existing owned session projection as
`GET /api/gateway/v1/topics/{topic}/history` and `GET
/api/gateway/v1/topics/{topic}/events`. Use the workspace session identifier
and the browser's current grant. Send the history page's opaque `earlier` on
older-page reads. A stream starts from the latest page's `resume` and
reconnects with its last event ID. Discard a stale cursor on HTTP 409 or an
SSE `resync` event. IDs and message rows come from the native projection.

`POST /api/gateway/v1/originals` and
`GET /api/gateway/v1/originals/{original}` use the existing paired
Conversation entry writer and receipt. The writer still requires its entry
binding revision, client-allocated original ID and CSRF header. Browser
workspace scope, original binding and native acceptance remain independently
checked. The topic reads do not add a direct topic writer or a transport grant.

## Home publication from a topic

The [Home journey](https://github.com/AlterMundi/daimon-home/pull/3) already
exercises a real Gateway topic and a synthetic Codex provider. Its private test
profile registers a local Home MCP publisher and verifies the actor, stable
publication ID, the same snapshot in web and house, and access revocation.
The fixture publisher is loopback-only. The test profile registers it in Codex
configuration and supplies a private binding file. This qualifies the journey and
the Home tool contract. Per-topic registration and served custody are still open.

Reuse the Home DAC read and publish actions with their expected revision and
idempotency key. Select the Home binding from the verified topic execution
identity and grant. Expose a narrowly scoped tool endpoint to workers. Resolve
its topic, actor and Home destination at the trusted receiving boundary. Keep
the Home bearer in the existing paired custody path behind the broker, out of
worker arguments, environment, MCP responses, prompts and native histories.
Verify Home's own actor readback against the selected binding before writes.
An ungranted topic, changed generation, wrong actor or unknown Home binding must
fail without a write. A same-UID private file by itself does not isolate a
credential from a native tool that can read host files.

Wire the same tool contract into each harness's supported registration path.
Qualify one synthetic native turn per adapter through the actual registration
and the same Home journey. Include an identical retry, a same-host wrong-topic
attempt, a stale binding, and assertions on the resulting Home author and
absence of the bearer in worker-visible material. Use the supported release
route with rollback and an effect receipt. Verify the Gateway broker itself
with an authenticated production readback.
