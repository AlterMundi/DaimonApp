#!/usr/bin/env python3
"""Offline checks of the soak's fault evaluator (review M3 r3, point 3):
evidence that does not belong to the affected original is not evidence.

usage: soak_evaluator_test.py
"""
import sys

from soak import Soak

QUOTA = {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}


def quota(**kw):
    ev = {'original': 'o-1', 'outcome': 'settled', 'turn_results': [QUOTA, {'result': 'completed'}],
          'notices': [{'x_kind': 'notice', 'x_covers': ['o-1'], 'text': 'Quota reached'}]}
    ev.update(kw)
    return all(Soak.contained('quota_refusal', ev).values())


CASES = [
    ('quota: its own refusal and a notice covering it', lambda: quota()),
    ('quota: a notice covering another original is not evidence',
     lambda: not quota(notices=[{'x_kind': 'notice', 'x_covers': ['o-2'], 'text': 'Quota reached'}])),
    ('quota: no refusal of its own attempt is not evidence', lambda: not quota(turn_results=[{'result': 'completed'}])),
    ('quota: another reason is not quota',
     lambda: not quota(turn_results=[dict(QUOTA, reason='busy'), {'result': 'completed'}])),
    ('lost outcome: settled without uncertainty is not evidence',
     lambda: not all(Soak.contained('lost_outcome', {'before_resolution': 'settled', 'outcome': 'settled',
                                                      'exposures': 1}).values())),
    ('worker crash: uncertain, resolved, exposed once', lambda: all(Soak.contained(
        'worker_crash', {'before_resolution': 'uncertain', 'outcome': 'resolved', 'exposures': 1}).values())),
]


def main():
    failed = 0
    for name, check in CASES:
        ok = check()
        failed += not ok
        print('PASS' if ok else 'FAIL', name)
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
