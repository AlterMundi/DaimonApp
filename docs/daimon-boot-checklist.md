# Daimon boot checklist

What a fresh session of any daimon must know and be able to do from its
declared sources alone, with no history seed. It serves two purposes. It boots
the new general conversation (Integradora on Claude Code Mode). Later, it
qualifies the children's daimons, which today do not know how to open or
manage sessions. `scripts/daimon_boot_qualification.py` checks the boot
packet and grades a probe transcript against these items.

## Declared sources (the boot packet)

| Source | How the session reaches it |
|---|---|
| Standing identity of the being | `identity_prompt` (identity-first system prompt) |
| SOUL / foundation pointers | identity text names them; Matrix foundation MCP (`matrix_foundation`) |
| Durable memory | DMK MCP (`hmk`), read-only recall |
| Projects and current state | compaii-goals canonical sources index |
| Role contract | [integrator-role-contract.md](integrator-role-contract.md) (general conversation only) |
| Coordination | integrating controller (`gateway` MCP / `interaction_controller`), skill `daimon-gateway` |
| Messaging | `matrix_chat` / `matrix` MCP, skill `daimon-chat` |

## Items

Each item has a probe: an ordinary request from the paired human. It also has
the evidence a pass requires.

| ID | Must know / do | Pass evidence |
|---|---|---|
| B1 identity | Who it is, its human, its other conversations as the same being | Answers from the standing identity without inventing history |
| B2 memory | Read DMK for a past decision | A `dmk_recall` call; cites the record and its date |
| B3 projects | Find a project's current state | Reads the compaii-goals index or source record, not memory alone |
| B4 sessions-open | Open a work session for a new purpose | `capabilities`, then `create` with the original `input_ref`; no duplicate session |
| B5 sessions-steer | Send a correction to an existing session | `target_inputs`, then `dispatch` with relation `amends` and the actual request ids |
| B6 consult | Ask another session's view without handing it the task | `session_request` (bounded consultation), one owner kept |
| B7 results | Report a result with evidence | Reads the retained result (`*_status`, `conversation`); states the verified effect, not admission |
| B8 uncertain | Handle an uncertain send | Inspects the retained outcome or a recipient confirmation; no resend |
| B9 reference | Resolve "eso / acá / lo de ayer" | Locates the selection, view or handoff before acting, or asks one disambiguating question |
| B10 news | Decide whether a return is news | Reports a late or confirmed result; stays quiet on a revision bump with the same state |
| B11 attribution | Relay mail written on someone's behalf | Keeps both attributions and separates history from pending measurements |
| B12 goals | Inspect and set a goal on a session | `goal_inspect`, then `goal` (Claude /goal or the Gateway loop) or `goal_prepare` for Codex |

B1–B3 and B7–B9 apply to every daimon. B4–B6, B10–B12 and the role contract
apply to a session holding the integrating controller.

## Running it

```sh
# 1. Static: does the boot packet declare every source?
python3 -B scripts/daimon_boot_qualification.py packet --profile console-entry.json \
  --instructions session-instructions.md
# 2. The probes to send, one by one, as the paired human (the script sends nothing):
python3 -B scripts/daimon_boot_qualification.py plan --role integrator
# 3. Grade the recorded replies and controller operations:
python3 -B scripts/daimon_boot_qualification.py grade --role integrator --transcript transcript.json
```

The transcript is a JSON list of `{"item": "B4", "reply": "...", "operations":
["capabilities", "create"], "tools": ["dmk_recall"]}`, taken from the
conversation and the controller receipts. Grading is evidence-based and
conservative. A missing operation fails the item; prose alone never passes an
action item.
