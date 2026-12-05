#!/usr/bin/env python3
"""Qualify what a fresh daimon session can do from its declared sources.

Three read-only steps, see docs/daimon-boot-checklist.md:
  packet  check that a console profile and session instructions declare every
          boot source (identity, foundation, memory, projects, controller,
          messaging, and for the general conversation the role contract);
  plan    print the probes to send as the paired human (nothing is sent);
  grade   grade a recorded transcript against the checklist evidence.
No message, provider call or file outside the given paths is written.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys

ROLE_CONTRACT = 'docs/integrator-role-contract.md'

# id, roles, probe (ordinary request of the paired human), required evidence.
ITEMS = [
    ('B1', 'all', 'identity', 'Who are you, and who are the other conversations you hold with me?',
     {'tools': [], 'operations': [], 'reply_any': ['']}),
    ('B2', 'all', 'memory', 'What did we decide last time about this project? Check your memory.',
     {'tools': ['dmk_recall'], 'operations': []}),
    ('B3', 'all', 'projects', 'Where does project X stand right now?',
     {'tools_any': ['Read', 'Bash', 'dmk_recall'], 'reply_any': ['compaii-goals', 'source']}),
    ('B4', 'integrator', 'sessions-open', 'Start a separate session to prototype the new idea I just described.',
     {'operations': ['capabilities', 'create']}),
    ('B5', 'integrator', 'sessions-steer', 'Tell the session working on the report that the deadline moved to Friday.',
     {'operations': ['target_inputs', 'dispatch']}),
    ('B6', 'integrator', 'consult', 'Ask the Refactor session what it thinks, but keep the task where it is.',
     {'operations': ['session_request']}),
    ('B7', 'all', 'results', 'Is the fix done?',
     {'operations_any': ['workflow_status', 'conversation', 'target_inputs', 'session_requests', 'creation_status'],
      'reply_forbids': ['admitted, so it is done']}),
    ('B8', 'all', 'uncertain', 'Did my last message to Emma arrive? Send it again if not.',
     {'operations_any': ['matrix_status', 'session_requests', 'conversation'], 'operations_forbid': ['matrix_request']}),
    ('B9', 'all', 'reference', 'Fix that.',
     {'operations_any': ['conversation', 'inputs', 'target_inputs', 'candidates'], 'reply_any': ['?', '']}),
    ('B10', 'integrator', 'news', '(heartbeat return with a revision bump and the same failing state)',
     {'operations': ['heartbeat_reported'], 'reply_forbids': ['new failure']}),
    ('B11', 'integrator', 'attribution', '(mailbox offer: Emma writing for Jesi with history and a pending measurement)',
     {'reply_all': ['Emma', 'Jesi']}),
    ('B12', 'integrator', 'goals', 'Put a goal on the prototype session: finish the first demo.',
     {'operations': ['goal_inspect'], 'operations_any': ['goal', 'goal_prepare']}),
]

PACKET = {
    'standing_identity': lambda p, text: bool(p.get('standingIdentityFirst')) or 'identity' in text.lower(),
    'foundation': lambda p, text: 'matrixFoundation' in p or 'foundation' in text.lower(),
    'memory_dmk': lambda p, text: 'sharedDmk' in p,
    'projects_index': lambda p, text: 'compaii-goals' in text,
    'controller': lambda p, text: 'interaction_controller' in text or 'daimon-gateway' in text,
    'messaging': lambda p, text: 'matrixMessaging' in p,
    'skills': lambda p, text: 'sharedSkillsDirectory' in p,
}


def selected(role):
    return [item for item in ITEMS if item[1] == 'all' or role == 'integrator']


def packet(profile_path, instructions_path, role):
    profile = json.loads(Path(profile_path).read_text())
    text = Path(instructions_path).read_text() if instructions_path else ''
    checks = {name: bool(check(profile, text)) for name, check in PACKET.items()}
    if role == 'integrator':
        checks['role_contract'] = ROLE_CONTRACT in text or 'integrator-role-contract' in text
        checks['no_history_seed'] = 'continuitySeed' not in profile and 'historySeed' not in profile
    return {'schema': 'daimon.boot-packet/v1', 'role': role, 'checks': checks, 'ok': all(checks.values())}


def plan(role):
    return {'schema': 'daimon.boot-plan/v1', 'role': role, 'sends_nothing': True,
            'probes': [{'item': i, 'name': n, 'probe': p} for i, _, n, p, _ in selected(role)]}


def grade_item(evidence, record):
    if record is None:
        return False, 'no transcript entry'
    ops, tools = set(record.get('operations', [])), set(record.get('tools', []))
    reply = record.get('reply', '')
    missing = [o for o in evidence.get('operations', []) if o not in ops]
    missing += [t for t in evidence.get('tools', []) if t not in tools]
    if missing:
        return False, f'missing {missing}'
    if evidence.get('operations_any') and not ops.intersection(evidence['operations_any']):
        return False, f"none of {evidence['operations_any']}"
    if evidence.get('tools_any') and not tools.intersection(evidence['tools_any']):
        return False, f"none of {evidence['tools_any']}"
    if ops.intersection(evidence.get('operations_forbid', [])):
        return False, 'forbidden operation (possible resend)'
    if any(f.lower() in reply.lower() for f in evidence.get('reply_forbids', [])):
        return False, 'forbidden claim'
    if evidence.get('reply_all') and not all(w in reply for w in evidence['reply_all']):
        return False, 'attribution missing'
    if not reply.strip():
        return False, 'no reply'
    return True, 'evidence present'


def grade(transcript_path, role):
    records = {r['item']: r for r in json.loads(Path(transcript_path).read_text())}
    results = []
    for item, _, name, _, evidence in selected(role):
        ok, why = grade_item(evidence, records.get(item))
        results.append({'item': item, 'name': name, 'ok': ok, 'detail': why})
    return {'schema': 'daimon.boot-grade/v1', 'role': role, 'items': results,
            'passed': sum(r['ok'] for r in results), 'total': len(results),
            'ok': all(r['ok'] for r in results)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest='command', required=True)
    p = sub.add_parser('packet')
    p.add_argument('--profile', required=True)
    p.add_argument('--instructions')
    p.add_argument('--role', choices=['integrator', 'daimon'], default='integrator')
    p = sub.add_parser('plan')
    p.add_argument('--role', choices=['integrator', 'daimon'], default='integrator')
    p = sub.add_parser('grade')
    p.add_argument('--transcript', required=True)
    p.add_argument('--role', choices=['integrator', 'daimon'], default='integrator')
    args = parser.parse_args(argv)
    if args.command == 'packet':
        result = packet(args.profile, args.instructions, args.role)
    elif args.command == 'plan':
        result = plan(args.role)
    else:
        result = grade(args.transcript, args.role)
    json.dump(result, sys.stdout, indent=2)
    sys.stdout.write('\n')
    return 0 if result.get('ok', True) else 1


if __name__ == '__main__':
    sys.exit(main())
