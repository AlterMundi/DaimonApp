#!/usr/bin/env python3
"""Negative checks of the v1 acceptance gate (scripts/v1_acceptance.py) and
its recorder (scripts/v1_ran.py): each rule fails when it is broken."""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance as gate  # noqa: E402
import v1_ran  # noqa: E402

J = 'tests/core_routes/journeys.py'
CONF = 'tests/adapter_conformance/src/cases.rs'


def row(ref, rid='r1'):
    return f'| {rid} | Given x, when y, then z | owner | keep | N | core | `{ref}` | — |'


def errors(text, ran):
    return gate.check(ran, text=text)[0]


class Routes(unittest.TestCase):
    def test_a_family_needs_every_required_route_not_another_one(self):
        ran = {'journeys': {'J11 acp-goose'}}
        got = errors(row(f'{J}::J11 '), ran)
        self.assertEqual(sorted(e.rsplit(' on ', 1)[1] for e in got),
                         sorted(f'{r} in this run' for r in gate.V1_ROUTES))
        ran['journeys'] |= {f'J11 {r}' for r in gate.V1_ROUTES}
        self.assertEqual(errors(row(f'{J}::J11 '), ran), [])

    def test_a_named_route_is_that_route_only(self):
        ran = {'journeys': {'J2 acp-antigravity: goes on'}}
        self.assertTrue(errors(row(f'{J}::J2 acp-muse: goes on'), ran))
        ran['journeys'].add('J2 acp-muse: goes on')
        self.assertEqual(errors(row(f'{J}::J2 acp-muse: goes on'), ran), [])

    def test_a_skip_is_only_the_one_written_down(self):
        case = 'goal_continues_while_progressing'
        ran = {'conformance': {f'claude-agent-sdk {case}'}}
        self.assertEqual([e.rsplit(' on ', 1)[1] for e in errors(row(f'{CONF}::{case}'), ran)], ['codex in this run'])
        ran['conformance'].add(f'codex {case}')
        self.assertEqual(errors(row(f'{CONF}::{case}'), ran), [])
        other = 'two_phase_submit'
        ran['conformance'] |= {f'{r} {other}' for r in ('claude-agent-sdk', 'codex', 'acp-antigravity')}
        self.assertEqual(len(errors(row(f'{CONF}::{other}'), ran)), 1)

    def test_a_summary_is_not_a_case(self):
        out = ['ROUTE acp-muse          ok passed 24 failed  0 skipped  9',
               'SKIP acp-muse goal_continues_while_progressing',
               'PASS acp-muse two_phase_submit']
        self.assertEqual(list(v1_ran.cases(out, 'conformance')), [('conformance', 'acp-muse two_phase_submit')])


class Table(unittest.TestCase):
    def test_an_indented_row_is_reported_not_skipped(self):
        table, errs = gate.rows(' ' + row(f'{J}::J11 '))
        self.assertEqual((table, len(errs)), ([], 1))

    def test_a_row_without_its_space_is_reported(self):
        table, errs = gate.rows(row(f'{J}::J11 ').replace('| r1', '|r1', 1))
        self.assertEqual((table, len(errs)), ([], 1))

    def test_the_catalog_is_well_formed(self):
        self.assertEqual(gate.check()[0], [])


if __name__ == '__main__':
    unittest.main()
