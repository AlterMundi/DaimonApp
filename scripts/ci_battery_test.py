#!/usr/bin/env python3
"""What a run of ci.yml does for a draft, a ready pull request and a push, and that nothing merges untested."""
import pathlib
import re
import subprocess
import tempfile
import unittest

import ci_battery as b

WORKFLOW = b.v1_acceptance.WORKFLOW.read_text()
JOBS = {j.split(':', 1)[0]: j for j in re.split(r'(?m)^  (?=[\w-]+:$)', WORKFLOW.split('\njobs:\n', 1)[1]) if j.strip() and not j.startswith(' ')}
# The ruleset "master: CI green before a merge", but `ledger`, which is of another workflow and runs always.
REQUIRED = re.search(r'(?s)requires these jobs by\n# name: (.*?) and ledger of', WORKFLOW)[1].replace('#', ' ').replace(',', ' ').split()
ALL = dict.fromkeys(('text', 'core', 'activity', 'audio', 'audio_own', 'matrix_host'), True) | {'dependencies': False}
NONE = dict.fromkeys(ALL, False)
MERGE = {'tree': 't1', 'parents': ['base', 'head']}
RECORD = {'schema': b.v1_acceptance.RECORD, 'complete': True, 'commit': 'c-of-the-pr', **MERGE}


def run(id=7, conclusion='success', status='completed', head='o/r'):
    return {'id': id, 'conclusion': conclusion, 'status': status, 'head_repository': {'full_name': head}, 'repository': {'full_name': 'o/r'}}


def holds(condition, outputs):
    """An `if` of the workflow, for a run whose scope job gave these outputs."""
    said = re.sub(r'needs\.scope\.outputs\.(\w+)', lambda m: repr(str(outputs.get(m[1], '')).lower()), condition)
    said = said.replace('always()', 'True').replace('!cancelled()', 'True').replace('&&', ' and ').replace('||', ' or ')
    return eval(said, {'__builtins__': {}})


def runs_with(outputs):
    """The jobs that run."""
    return {n for n, j in JOBS.items() if holds((re.findall(r'(?m)^    if: (.+)$', j) or ['True'])[0], outputs)}


def push(runs=lambda head: [run()], record=lambda run: RECORD, before='base', merge=MERGE, wait=lambda s: None):
    return b.decide('push', False, lambda: b.tested(merge, before, runs, record, wait))


class Decision(unittest.TestCase):
    def test_a_draft_is_quick_and_a_ready_one_whole(self):
        self.assertEqual(b.decide('pull_request', True, None)[0], 'quick')
        self.assertEqual(b.decide('pull_request', False, None)[0], 'full')

    def test_the_push_of_the_merge_that_was_tested_points_to_its_run(self):
        self.assertEqual(push()[:2], ('reused', 7))

    def test_any_doubt_runs_the_whole(self):
        def broken(*_):
            raise subprocess.CalledProcessError(1, 'gh')
        for what, given in {
                'another tree': {'record': lambda r: {**RECORD, 'tree': 't2'}},
                'the base moved': {'record': lambda r: {**RECORD, 'parents': ['older', 'head']}},
                'a run that was not whole, or expired, has no record': {'record': lambda r: None},
                'a record from before this one': {'record': lambda r: {k: v for k, v in RECORD.items() if k not in MERGE}},
                'not green': {'runs': lambda h: [run(conclusion='failure')]},
                'no run': {'runs': lambda h: []},
                'of a fork': {'runs': lambda h: [run(head='x/r')]},
                'GitHub does not answer': {'runs': broken},
                'several merges in one push': {'before': 'older'},
                'not a merge': {'merge': {'tree': 't1', 'parents': ['base']}}}.items():
            with self.subTest(what):
                self.assertEqual(push(**given)[0], 'full')

    def test_a_run_in_its_last_seconds_is_waited_for_and_a_long_one_is_not(self):
        answers, waits = iter([[run(status='in_progress', conclusion=None)], [run()]]), []
        self.assertEqual(push(runs=lambda h: next(answers), wait=waits.append)[0], 'reused')
        self.assertEqual(waits, [15])
        waits.clear()
        self.assertEqual(push(runs=lambda h: [run(status='in_progress', conclusion=None)], wait=waits.append)[0], 'full')
        self.assertLessEqual(sum(waits), 120)

    def test_real_merges(self):
        """The merge that GitHub tests and the one that it makes on master have another name, and are the same."""
        with tempfile.TemporaryDirectory() as d:
            def git(*a, **k):
                return subprocess.run(['git', '-C', d, '-c', 'user.name=x', '-c', 'user.email=x@x', *a], check=True, capture_output=True, text=True).stdout.strip()

            def commit(name):
                pathlib.Path(d, name).write_text(name)
                git('add', '.')
                git('commit', '-qm', name)
                return git('rev-parse', 'HEAD')

            def merged(base, head, words):
                git('checkout', '-q', '--detach', base)
                git('merge', '-q', '--no-ff', '-m', words, head)
                at, b.v1_acceptance.ROOT = b.v1_acceptance.ROOT, pathlib.Path(d)
                try:
                    return git('rev-parse', 'HEAD'), b.v1_acceptance.merge('HEAD')
                finally:
                    b.v1_acceptance.ROOT = at
            git('init', '-q')
            base = commit('a')
            head = commit('of the pull request')
            git('checkout', '-q', '--detach', base)
            moved = commit('of another one')
            (one, tested), (two, same), (_, other) = merged(base, head, 'Merge head into base'), merged(base, head, 'Merge pull request #1'), merged(moved, head, 'x')
        self.assertNotEqual(one, two)
        got = {**RECORD, **tested, 'commit': one}
        self.assertEqual(push(merge=same, before=base, record=lambda r: got)[0], 'reused')
        self.assertEqual(push(merge=other, before=moved, record=lambda r: got)[0], 'full')
        self.assertEqual(b.reused(got, same, two, '7'), {**got, 'commit': two, 'tested_in': {'run': 7, 'commit': one}})
        with self.assertRaises(ValueError):
            b.reused(got, other, two, '7')


class Workflow(unittest.TestCase):
    def test_leaving_draft_runs_it_again(self):
        self.assertIn('types: [opened, synchronize, reopened, ready_for_review]', WORKFLOW.split('jobs:')[0])
        self.assertIn('cancel-in-progress: true', WORKFLOW.split('jobs:')[0])

    def test_nothing_merges_on_a_draft(self):
        """Skipped counts as passed: these two run, and their first step ends them red, also when the scope job broke."""
        for outputs in (b.outputs('quick', ALL), b.outputs('quick', NONE), {}):
            self.assertLessEqual({'text', 'v1-acceptance'}, runs_with(outputs) & set(REQUIRED))
            for job in ('text', 'v1-acceptance'):
                first = JOBS[job].split('    steps:\n')[1].split('\n      - ')[0]
                self.assertTrue(holds(re.search(r'        if: (.+)', first)[1], outputs))
                self.assertIn('exit 1', first)

    def test_a_ready_one_has_every_job_whatever_it_touches(self):
        whole = runs_with(b.outputs('full', NONE))
        self.assertEqual(set(JOBS) - whole, {'audio', 'matrix-host'})   # these two are of what the change touches
        self.assertEqual(runs_with(b.outputs('full', ALL)), set(JOBS))
        self.assertLessEqual(set(REQUIRED), set(JOBS))
        for job in ('text', 'v1-acceptance'):
            self.assertFalse(holds(re.search(r'        if: (.+)', JOBS[job])[1], b.outputs('full', NONE)))

    def test_a_draft_has_no_journey_and_its_own_unit_tests(self):
        always = {'scope', 'matrix-execution', 'routing-evaluation', 'deploy-tool', 'speech-rendering', 'core-dependencies', 'dashboard', 'text', 'v1-acceptance'}
        self.assertEqual(runs_with(b.outputs('quick', NONE)), always)
        self.assertEqual(runs_with(b.outputs('quick', ALL)), always | {'text-check', 'text-workers', 'core', 'activity', 'audio', 'matrix-host'})
        self.assertNotIn('audio', runs_with(b.outputs('quick', ALL | {'audio_own': False})))
        self.assertEqual(len(re.findall(r"(?m)^        if: needs\.scope\.outputs\.battery == 'full'$", JOBS['core'])), 3)

    def test_the_push_that_was_tested_repeats_no_battery_and_keeps_the_caches(self):
        same = runs_with(b.outputs('reused', ALL))
        self.assertFalse(same & {'core', 'core-routes', 'audio', 'text', 'activity'} or [j for j in same if j.startswith('text-')])
        self.assertIn('v1-acceptance', same)
        self.assertFalse(holds(re.search(r'        if: (.+)', JOBS['v1-acceptance'])[1], b.outputs('reused', ALL)))
        self.assertEqual(runs_with(b.outputs('reused', ALL | {'dependencies': True})) - same, {'core', 'text-check', 'text-build'})


if __name__ == '__main__':
    unittest.main()
