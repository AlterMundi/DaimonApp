# OpsBridge map contract

OpsBridge is the shared view from the bridge's Command station: the paired
human and their daimon see, point at and act on the whole creative process at
several scales: topics, projects, requests between topics, goals and activity.
This document defines the map that OpsBridge reads and the A2UI surface it
publishes. Tracking issue: [#1263](https://github.com/AlterMundi/DaimonApp/issues/1263).

The map follows three contracts in
[daimon-matrix](https://github.com/AlterMundi/daimon-matrix/tree/main/docs):
`topic-contract.md` (what every topic has and its lifecycle),
`project-contract.md` (projects, repositories, issue records, checkpoints and
the house standard) and `space-generator-contract.md` (the generated space that
mounts this surface). Where they disagree with this document, they win.

## Principle

The map is a read projection. It derives every value from its owning record at
an exact revision and keeps no second state. Missing evidence is shown as
unknown, never inferred. Actions are performed by the owning application;
OpsBridge only forwards the typed request and shows the confirmed effect.

## Entities and their sources

| Entity | Owning source | Read |
| --- | --- | --- |
| Topic | Gateway topic catalog ([topic-catalog.md](topic-catalog.md)) and session state | title, stable selector, harness, workspace claim, lifecycle, pending human action |
| Lifecycle | Gateway session, goal service ([goal-service.md](goal-service.md)) and holds | `active`, `paused`, `blocked`, `finished`, `archived`, `resumable`, or `unknown` |
| Request | Coordination graph ([coordination-graph.md](coordination-graph.md)) | from/to topic, state, delivery, start/finish, harness, result receipt |
| Project and repository | Project checkpoints ([project-checkpoint-shadow.md](project-checkpoint-shadow.md)) | project and repository IDs, `git:` locator, full commit, decisions, dependencies, next actions |
| Issue | The project's issue record (forge or distributed record) | ID, state, title, assignee, links |
| Surface | Published A2UI surfaces at their exact version | surface ID, version, audience, owning topic/project |
| Memory (optional) | DaimonMemoryKit read contract ([daimon-memory-kit#112](https://github.com/AlterMundi/daimon-memory-kit/issues/112)) | records, revisions, writes/recalls, links |
| Models, accounts, usage (optional) | Owning readbacks ([holodeck#68](https://github.com/AlterMundi/holodeck/issues/68)) | configured vs observed model, account status, confirmed usage |

Each value carries its source, its observation time and the revision it was read
at. A topic links to its projects only through checkpoints; name-based guesses
are not links.

## Map snapshot

The map is a typed snapshot keyed by the revisions of its inputs:

```json
{
  "schema": "dm.opsbridge-map/v1",
  "observed_at": "RFC3339",
  "inputs": {"topics": "rev", "graph": "cursor", "checkpoints": "rev", "issues": {"repo": "etag"}},
  "topics": [{"selector": "t464039", "title": "Bridge", "harness": "claude",
              "lifecycle": {"state": "active", "source": "gateway.session", "at": "..."},
              "human_action": null, "projects": ["project-uuid"], "workspace": "claimed"}],
  "projects": [{"id": "project-uuid", "repositories": [{"id": "...", "locator": "git:...", "commit": "40-hex"}],
                "issues": {"open": 3, "source": "github:AlterMundi/holodeck"}, "surfaces": ["surface-id@version"]}],
  "requests": [{"id": "uuid", "from": "t464039", "to": "t444167", "state": "TASK_STATE_WORKING", "since": "..."}],
  "unknown": [{"what": "lifecycle", "topic": "t398857", "reason": "no session read"}]
}
```

The same input revisions produce the same snapshot (coherence). Every topic,
project and surface in the sources appears (coverage); anything that cannot be
resolved appears in `unknown` with its reason.

## Updates

Until the coordination event log exists, the map is read on open and refreshed
on a bounded interval, and each refresh states its time. With the event log the
map applies events in order and re-reads an entity only when an event names it.
Regenerating the space is never needed for live state.

## Surface and projections

OpsBridge publishes one versioned A2UI surface. Holodeck mounts it in the
bridge stations and the situation table; the web unfolds the same stations with
the same information (topic contract, development and publication modes).
Permissions decide what each participant sees; the surface never widens a grant.

- **Stations**: one per active project or front, summarising its topics,
  requests, issues and pending human action; entering opens the topic or
  project room.
- **Situation table**: the whole map at a glance, filterable by lifecycle and
  by "needs a human".
- **Command**: the daimon's multi-appendage form. Each appendage is one active
  piece of work (a request from the graph or a running topic turn or goal). Its
  posture derives from state: reaching and waiting (submitted), on the console
  (working), still with a warning light (failed or held), retracted (paused).
  Selecting the avatar opens the integrating conversation; selecting an
  appendage opens its topic.

## Shared references

A pointer or selection shared on the map carries the entity type and ID, its
source revision and the selection, so that both participants refer to the same
thing rather than to an image of it.

## Actions

Actions are typed requests to the owning application, never writes by
OpsBridge: open a topic, pause/resume/clear a goal, send a session request,
open or comment an issue. Validation and authority remain with the owner; the
map shows the effect once the owner confirms it, identically in every
projection.

## Acceptance

- A fixture with active, paused, blocked and finished topics, one pending
  request and one topic without checkpoints renders all of them, the last with
  its `unknown` reason.
- Re-reading the same input revisions yields a byte-identical snapshot.
- A goal paused from another topic is reflected after the next refresh (or
  event) without OpsBridge writing any state.
- Holodeck and the web show the same stations for the same participant.

## Example and acceptance fixtures

`docs/fixtures/opsbridge-map/` holds a reproducible example for the Nicolás +
CompAII pair and the acceptance journey Holodeck integrates against:

- `snapshot-nicolas-compaii.json`: a `dm.opsbridge-map/v1` snapshot built from
  real sources observed on 2026-12-03 (Gateway topics, a coordination-graph
  page with exact request IDs, repository commits and issue counts). Missing
  sources are listed under `unknown` with their reason; topic→project links
  are marked inferred until project checkpoints exist.
- `acceptance-journey.json`: World → Command → Bridge → topic cabin → return,
  with the latency baseline measured by #Bridge and the acceptance targets.
- `check.py`: validates both files offline and prints the snapshot's canonical
  SHA-256 for coherence checks.
