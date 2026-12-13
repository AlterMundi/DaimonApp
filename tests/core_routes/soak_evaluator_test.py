#!/usr/bin/env python3
"""Offline checks of the soak's fault evaluator (review M3 r3, point 3):
evidence that does not belong to the affected original is not evidence.

usage: soak_evaluator_test.py
"""
import sys
import time
import types

from soak import Soak

QUOTA = {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}


def quota(**kw):
    ev = {'original': 'o-1', 'outcome': 'settled', 'turn_results': [QUOTA, {'result': 'completed'}],
          'notices': [{'x_kind': 'notice', 'x_covers': ['o-1'], 'text': 'Quota reached'}]}
    ev.update(kw)
    return all(Soak.contained('quota_refusal', ev).values())


def gate(admission=0.03, first_text=0.01, complete=0.02, n=12):
    """The latency gate on one route with n warm samples of each measure:
    True when the soak would pass it."""
    s = Soak.__new__(Soak)
    s.routes, s.faults, s.requested, s.fault_routes = ['claude-sdk'], [], [], {}
    s.started, s.load_start = time.monotonic(), (0, 0, 0)
    s.args = types.SimpleNamespace(min_samples=10, enforce_latency=True, smoke=False, interval=20, pacing_ms=1000)
    s.originals = [{'route': 'claude-sdk', 'fault': None, 'cold': False, 'outcome': 'settled', 'violations': [],
                    'admission_ms': admission, 'first_text_ms': first_text, 'complete_ms': complete}
                   for _ in range(n)]
    return s.report()['routes']['claude-sdk']['latency_ok']


CASES = [
    ('latency: every measure within its threshold passes', lambda: gate()),
    ('latency: an admission regression fails the soak', lambda: not gate(admission=2.0)),
    ('latency: a complete-reply regression fails the soak', lambda: not gate(complete=2.0)),
    ('latency: a first-text regression fails the soak', lambda: not gate(first_text=2.0)),
    ('latency: too few samples fail the soak', lambda: not gate(n=3)),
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
