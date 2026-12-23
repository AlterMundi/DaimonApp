#!/usr/bin/env python3
"""Negative checks of the v1 acceptance gate (scripts/v1_acceptance.py) and
its recorder (scripts/v1_ran.py): each rule fails when it is broken."""
import json
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance as gate  # noqa: E402
import v1_ran  # noqa: E402

J = 'tests/core_routes/journeys.py'
CONF = 'tests/adapter_conformance/src/cases.rs'


S1 = 'tests/core_journeys/j_reactions.py::R1 received, incorporated, answered; typing while it works'
S2 = 'tests/core_journeys/j_reactions.py::R3 a stop takes the reaction away'
TEST = 'tests/core_journeys/j01_originals.py::J1 every original kept, answered once, complete reply visible'
SAID = '2026-12-23 telegram:7 '


def row(ref=None, rid='r1', cls='keep', gate='core', still='—', production='telegram: missing', status=None,
        used='always', settings='—', decision='—'):
    """A v1 row; `ref` is a test scenario."""
    if status is None:
        status = 'missing' if 'missing' in production or still != '—' else 'shown'
    tests = f'`{ref}`' if ref else '—'
    return (f'| {rid} | Given x, when y, then z | owner | {cls} | N | {gate} | {tests} | {still} '
            f'| {production} | {status} | {used} | {settings} | {decision} |')


def shown(*refs, surface='telegram', **more):
    return row(production='<br>'.join(f'{surface}: `{r}`' for r in refs), **more)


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


class Status(unittest.TestCase):
    def test_a_test_scenario_or_open_text_never_shows_a_row(self):
        self.assertEqual(errors(row(TEST), None), [])
        self.assertTrue(errors(row(TEST, status='shown'), None))
        self.assertTrue(errors(shown(S1, still='half', status='shown'), None))
        self.assertEqual(errors(shown(S1), None), [])
        self.assertTrue(errors(shown(S1, status='missing'), None))

    def test_a_test_scenario_is_refused_as_a_production_one_and_the_other_way(self):
        for ref in (TEST, f'{J}::J11 ', f'{CONF}::two_phase_submit', 'tests/core_routes/kit_checks.py::K72 Claude runs'):
            self.assertTrue(any('does not run on the production entry' in e for e in errors(shown(ref), None)), ref)
        self.assertTrue(any('name it in the production cell' in e for e in errors(row(S1), None)))
        for ref in (f'{J}::J2 codex: the production entry goes on after its worker is killed',
                    'tests/core_routes/kit_checks.py::K84 a file an answer names arrives in the topic'):
            self.assertEqual(errors(shown(ref), None), [], ref)

    def test_one_surface_without_its_scenario_leaves_the_row_missing(self):
        both = f'telegram: `{S1}`<br>web: missing'
        self.assertEqual(errors(row(production=both), None), [])
        self.assertTrue(errors(row(production=both, status='shown'), None))

    def test_a_malformed_production_cell_is_refused(self):
        for cell in ('—', 'telegram', 'somewhere: missing', 'telegram: done', f'telegram: missing<br>telegram: `{S1}`',
                     f'telegram: `{S1}` `{S2}`', f'telegram: soon `{S1}`'):
            self.assertTrue(errors(row(production=cell, status='missing'), None), cell)

    def test_a_v1_row_needs_every_cell(self):
        self.assertTrue(errors('| r1 | s | o | keep | N | core | — | open |', None))
        self.assertEqual(errors('| r1 | s | o | drop | N | core | — | — |', None), [])

    def test_a_production_scenario_that_did_not_pass_fails_the_run(self):
        self.assertTrue(errors(shown(S1), {'j_reactions': set()}))
        self.assertEqual(errors(shown(S1), {'j_reactions': {S1.split('::')[1]}}), [])

    def test_a_decision_cites_and_decides_one_row(self):
        for said in ('yes', '2026-12-23 they said so class', '2026-12-23 telegram:7', '2026-12-23 telegram:7 all',
                     '2026-12-23 https://github.com/a/b/issues/1 class'):
            self.assertTrue(errors(row(decision=said), None), said)
        self.assertEqual(errors(row(decision='2026-12-23 https://github.com/a/b/issues/1#issuecomment-2 class, move'), None), [])
        bulk = '\n'.join(row(rid=r, decision=SAID + 'move') for r in ('r1', 'r2'))
        self.assertTrue(any('one word decides one row' in e for e in errors(bulk, None)))


class Base(unittest.TestCase):
    """What a change loses against the base branch."""

    def loses(self, base, head, kind):
        """Refused without a decision, and with one of any other kind."""
        got = gate.compare(base, head())
        self.assertTrue(got, 'not refused')
        other = 'used' if kind != 'used' else 'set'
        self.assertTrue(gate.compare(base, head(decision=SAID + other)))
        self.assertEqual(gate.compare(base, head(decision=SAID + kind)), [])

    def test_what_stays_the_same_or_improves_passes(self):
        for base, head in ((row(TEST), row(TEST)), (row(TEST), shown(S1, ref=None) .replace('| — | — | telegram', f'| `{TEST}` | — | telegram')),
                           (row(still='a; b', production=f'telegram: `{S1}`'), row(still='a', production=f'telegram: `{S1}`<br>telegram: `{S2}`')),
                           (row(cls='doubt'), shown(S1)), (row(), row(still='—', settings='alerts'))):
            self.assertEqual(gate.compare(base, head), [])

    def test_the_missing_rows_do_not_grow(self):
        old = shown(S1)
        self.loses(old, lambda **k: old + '\n' + row(rid='r2', **k), 'missing')
        self.assertEqual(gate.compare(old, old + '\n' + shown(S2, rid='r2')), [])
        self.loses(row(cls='doubt'), lambda **k: row(**k), 'missing')

    def test_a_row_does_not_go_nor_change_its_id(self):
        self.assertTrue(gate.compare(row() + '\n' + row(rid='r2'), row()))
        self.assertTrue(gate.compare(row(), row(rid='r9', decision=SAID + 'missing')))
        self.assertEqual(gate.compare(row(cls='drop'), ''), [])

    def test_a_class_or_a_gate_does_not_go_down(self):
        for cls in ('drop', 'doubt', 'transition', 'next-stage', 'out-of-scope'):
            self.loses(row(), lambda cls=cls, **k: row(cls=cls, **k), 'class')
        self.loses(row(), lambda **k: row(gate='ecosystem', **k), 'class')
        self.loses(row(cls='doubt'), lambda **k: row(cls='drop', **k), 'class')

    def test_a_scenario_does_not_go(self):
        self.loses(row(TEST), lambda **k: row(**k), 'scenario')
        self.loses(shown(S1, S2), lambda **k: shown(S1, **k), 'scenario')
        # Another one in its place does not excuse it while its suite runs it.
        self.loses(row(TEST), lambda **k: row(f'{J}::J11 ', **k), 'scenario')
        # A renamed case does.
        renamed = TEST.replace('every original kept', 'an earlier name')
        self.assertEqual(gate.compare(row(renamed), row(TEST)), [])
        self.assertTrue(gate.compare(row(renamed), row()))

    def test_open_parts_do_not_grow_nor_close_by_themselves(self):
        self.loses(row(), lambda **k: row(still='a', **k), 'open')
        self.loses(row(still='a'), lambda **k: row(still='a; b', **k), 'open')
        kept = f'telegram: `{S1}`'
        self.loses(row(still='a', production=kept), lambda **k: row(production=kept, **k), 'open')

    def test_a_shown_row_does_not_go_missing(self):
        got = gate.compare(shown(S1), row(production=f'telegram: `{S1}`<br>web: missing'))
        self.assertTrue(any('was shown' in e for e in got))

    def test_a_reviewer_is_told_what_a_change_claims(self):
        self.assertEqual(gate.claims(shown(S1), shown(S1)), [])
        self.assertIn('typing while it works', gate.claims(row(), shown(S1))[0])
        self.assertIn('telegram:7', gate.claims(row(), row(decision=SAID + 'move'))[0])

    def test_a_surface_a_use_or_a_setting_does_not_go(self):
        two = 'telegram: missing<br>web: missing'
        self.loses(row(production=two), lambda **k: row(**k), 'surface')
        self.loses(row(), lambda **k: row(used='command:status', **k), 'used')
        self.loses(row(used='goal, requests'), lambda **k: row(used='goal', **k), 'used')
        self.assertEqual(gate.compare(row(used='goal'), row(used='always')), [])
        self.loses(row(settings='alerts'), lambda **k: row(**k), 'set')

    def test_an_old_decision_excuses_nothing_new(self):
        said = SAID + 'class, scenario'
        self.assertTrue(gate.compare(row(TEST, decision=said), row(decision=said)))
        self.assertTrue(gate.compare(row(decision=said), row(cls='drop', decision=said)))

    def test_the_catalog_before_the_gate_freezes_what_was_missing(self):
        old = f'{gate.OLD_HEADER}\n{gate.OLD_RULE}\n| r1 | s | o | keep | N | core | `{TEST}` | — |'
        self.assertEqual(gate.compare(old, row(TEST) + '\n' + row(rid='r2')), [])
        for lost in (row(), row(TEST, cls='drop'), row(TEST, rid='r2')):
            self.assertTrue(gate.compare(old, lost))


class Record(unittest.TestCase):
    def test_a_release_carries_its_commit_whole(self):
        c = 'a' * 40
        with tempfile.TemporaryDirectory() as d:
            entry, flag = (pathlib.Path(d) / n for n in ('daimon-entry', 'daimon-engine-flag'))
            entry.write_bytes(b'..' + c.encode() + b'..')
            with self.assertRaises(ValueError):
                gate.stamped(d, c)
            flag.write_bytes(c.encode())
            gate.stamped(d, c)
            for bad in (b'unstamped', b'b' * 40, c.encode() + b'-dirty'):
                flag.write_bytes(bad)
                with self.assertRaises(ValueError):
                    gate.stamped(d, c)

    def test_a_record_is_of_one_commit_and_a_complete_run(self):
        good = gate.record('c1', shown(S1))
        self.assertEqual(good['rows'], {'r1': 'shown'})
        with tempfile.TemporaryDirectory() as d:
            p = pathlib.Path(d) / 'r.json'
            p.write_text(json.dumps(good))
            self.assertEqual(gate.read_record(p, 'c1'), good)
            for commit, change in (('c2', {}), ('c1', {'complete': False}), ('c1', {'schema': 'x'})):
                p.write_text(json.dumps({**good, **change}))
                with self.assertRaises(ValueError):
                    gate.read_record(p, commit)


if __name__ == '__main__':
    unittest.main()
