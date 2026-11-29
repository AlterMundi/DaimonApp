# Coordination graph

The graph is a read-only projection of Gateway's retained local requests. It
serves the same typed JSON to the existing integrating controller tool and
the authenticated owner command. It neither starts a model nor recovers a
request. This is the read-model phase of [#1191](https://github.com/AlterMundi/DaimonApp/issues/1191).

## Read a page or an edge

Call the Gateway controller exposed by the current adapter:

```json
{"operation":"coordination_graph","arguments":{"limit":16}}
```

The corresponding CLI calls the same projection through the owner socket:

```sh
daimon-gateway --control CONFIG coordination graph '{"limit":16}'
```

The owner and integrating conversation see retained edges in the configured
chat. An enrolled work conversation sees edges incident to its own topic
through its current turn's controller. Use `next_before` as `before` for older
edges, or pass an exact `request_id` to inspect one edge. Page size is 1–24
(default 16), newest requests first. Independent task and return counters describe that page's edges.
A cursor pages requests by admission order, and each page reflects the
current receipt state at the time it is read.

## Evidence and recovery

One edge is one retained request. `task` describes the destination lifecycle
and `return_leg` describes delivery back to its caller. A completed task with
return leg `none` has no exact canonical result. Gateway does not infer
`input-required` or `auth-required` from undifferentiated errors. `incorporated`
requires a retained coverage declaration for the
exact return instruction in its accepted native turn. It is evidence of the
declaration. A canonical result ID is evidence of a retained result, including
results without completed coverage. Subscription exhaustion is classified as
a provider failure when the matching turn retains a subscription-limit
receipt. Other failed turns without a typed cause report a failure with reason `unknown`. Refusals
before a request is recorded are outside this projection.

Action entries name candidates from existing scoped controls; those controls
must still validate current authorization, binding and effects. The graph
does not grant authority. For example, a retained result without a return can
be inspected by the original work-topic caller with `session_receive` where
that controller supports it. A retained known-unsent edge can be considered
for the local owner command `input handoff-recover`. An uncertain edge offers
inspection only. Prompt text, response text and raw provider errors do not
appear in the graph.
