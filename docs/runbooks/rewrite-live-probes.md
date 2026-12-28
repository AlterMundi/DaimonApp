# Runbook: model-free live probes of the Rewrite (#1638)

The release gate is the executable scenarios of the
[acceptance list](../ecosystem-capability-catalog.md), in CI. In production
only these probes run, every 15 minutes. None starts a model turn or uses
quota, and none changes state, except the canary, which sends one synthetic
original to a worker that only echoes it.

`scripts/live_probes.py CONFIG.json [--only NAME]...` prints one JSON line per
probe (`ok`, `failed` or `not_configured`) and exits 1 when one failed. A
probe without its section in the configuration is `not_configured`, which is
not a failure. Tests: `python3 -B scripts/live_probes_test.py` (in CI).

| probe | what it shows | configuration |
|---|---|---|
| `canary_turn` | one original reaches the canary target through the serving Gateway and its reply is visible (daimon-deploy's canary; the target's worker is `deploy/daimon-deploy/canary_worker.py`, zero quota). It proves visibility, not exactly one reply: that is the journeys' (J1, J16) | `gateway`, `profile`, `target`, optional `timeout_seconds`, `require_publication` |
| `entry_health` | the new core's entry answers `/v1/health` with every MCP server and plugin `configured` and its standing identity `valid` | `status` (the entry's `host:port`) |
| `heartbeat_mailbox` | `heartbeat status` is `healthy` (no lane breaks its liveness invariant) and Messaging reads the configured inbox | `gateway`, `profile` |
| `alerts_delivery` | Daimon Alerts reports `healthy` and no notice is `pending` or `uncertain` for longer than the bound | `url`, `token_file` (a credential with the `status` and `read` grants), optional `max_age_minutes` (15) |
| `reaper_health` | every lease of a unit can be read, no look is held by something that cannot be, and none that is over still runs with no entry looking at it | optional `dir` (`~/.local/state/daimon-lease`), `overdue_hours` (2) |
| `signin_reachability` | the shared sign-in page answers with its sign-in and its recovery path | `url`, `markers` |

Example (ITACA):

```json
{
  "canary_turn": {"gateway": "RELEASE/daimon-gateway", "profile": "RELEASE/gateway.toml", "target": "Canary"},
  "entry_health": {"status": "127.0.0.1:18798"},
  "heartbeat_mailbox": {"gateway": "RELEASE/daimon-gateway", "profile": "RELEASE/gateway.toml"},
  "alerts_delivery": {"url": "http://127.0.0.1:PORT", "token_file": "PRIVATE/alerts-read.token"},
  "reaper_health": {},
  "signin_reachability": {"url": "https://auth.dmn.homes/", "markers": ["id=\"passkey-action\"", "href=\"/access?request="]}
}
```

## Run once by hand

```sh
python3 -B scripts/live_probes.py ~/.config/daimon-probes/probes.json
```

Every line is a separate result: one failed probe does not stop the others.

## Every 15 minutes (not installed)

Nothing installs this. When the operator does, it is one user timer per body,
running the serving release's copy:

```ini
# daimon-live-probes.service
[Service]
Type=oneshot
ExecStart=/usr/bin/python3 -B %h/daimon-gateway/current/scripts/live_probes.py %h/.config/daimon-probes/probes.json
TimeoutStartSec=300

# daimon-live-probes.timer
[Timer]
OnCalendar=*:0/15
RandomizedDelaySec=60
[Install]
WantedBy=timers.target
```

A failed probe fails the unit. Daimon Alerts sees it only if the body's
service monitor watches `daimon-live-probes.service`; adding it there is part
of the installation. The probes do not publish incidents themselves.

## What each failure means

- `canary_turn`: the Gateway did not capture, deliver or show the canary
  original in time. The receipt's `phase` says where it stopped.
- `entry_health`: the entry is down, or a server or plugin was left out (its
  name is in the detail), or the standing identity is not the current valid
  one (the entry serves `.last-valid` and has told the owner).
- `heartbeat_mailbox`: a lane is broken (its name is in the detail) or
  Messaging reads another inbox; see interaction-heartbeat.md, "Self-healing
  lanes".
- `alerts_delivery`: the service is degraded or unobserved, or a notice was
  not delivered (its delivery id is in the detail). A claimed notice is never
  sent twice: reconcile it, do not retry it.
- `reaper_health`: a lease cannot be read, or something else that is needed
  to decide about one cannot (`held` names it: repair or remove that file;
  until then nothing is stopped); or a unit runs past its
  end and no entry of the host looked at it or could stop it (`journalctl` of
  any of them says why). It may be one that a Topic that is down waits for,
  or one of a Topic on a release that knows no leases.
- `signin_reachability`: auth.dmn.homes is down or its page lost the
  sign-in or the recovery link. People may be locked out: tell Clúster.

## Checked on ITACA, 2026-12-18 (read-only)

`entry_health` (#Rewrite's entry), `heartbeat_mailbox`, `reaper_health`
(no lease existed yet) and
`signin_reachability` passed. `canary_turn` and `alerts_delivery` were not
run: the first sends an original, the second needs a read credential.
