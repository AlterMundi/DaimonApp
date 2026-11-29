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

One edge is one retained request. Gateway feeds observed transitions into the
Daimon A2A reducer and reports its `state`, `delivery`, `return`, typed
reasons and recommended `actions`. A completed destination with no retained
outcome has `state: TASK_STATE_COMPLETED` and `return: none`. An advance can
have both a receiving native receipt and a coverage declaration, while the
terminal `return` remains `none`. The receipts identify an advance separately.

When legacy receipts lack a definitive reason for a failed or refused
request, `state` and `actions` are null and `projection_gap` identifies the
missing evidence. The read does not supply a default reason to make the
transition fit. Refusals before a request is retained are outside this
projection. Incorporation records a coverage declaration from the accepted
turn for the exact return instruction.

Reducer actions describe possible lifecycle transitions. Before acting, the
current scoped Gateway control independently checks authorization, binding and
prior effects. Uncertain delivery can be inspected. Known-unsent delivery can
be explicitly recovered after its cause is fixed. Prompt text, response text
and raw provider errors stay outside the projection.

For local qualification, place the `daimon-a2a` checkout beside this repository.
The manifest uses its workspace crate as a path dependency. A standalone CI
checkout needs a reproducible source for that dependency before integration.
