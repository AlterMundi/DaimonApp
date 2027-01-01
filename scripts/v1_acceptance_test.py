#!/usr/bin/env python3
"""Negative checks of the v1 acceptance gate (scripts/v1_acceptance.py) and
its recorder (scripts/v1_ran.py): each rule fails when it is broken."""
import json
import pathlib
import re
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


def own(route):
    return f'J2 {route}: the production entry goes on after its worker is killed'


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
        got = errors(row(f'{J}::J11'), ran)
        self.assertEqual(sorted(e.rsplit(' on ', 1)[1] for e in got),
                         sorted(f'{r} in this run' for r in gate.V1_ROUTES))
        ran['journeys'] |= {f'J11 {r}' for r in gate.V1_ROUTES}
        self.assertEqual(errors(row(f'{J}::J11'), ran), [])

    def test_a_named_route_is_that_route_only(self):
        ran = {'journeys': {own('acp-antigravity')}}
        self.assertTrue(errors(shown(f"{J}::{own('acp-muse')}"), ran))
        ran['journeys'].add(own('acp-muse'))
        self.assertEqual(errors(shown(f"{J}::{own('acp-muse')}"), ran), [])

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
        table, errs = gate.rows(' ' + row(f'{J}::J11'))
        self.assertEqual((table, len(errs)), ([], 1))

    def test_a_row_without_its_space_is_reported(self):
        table, errs = gate.rows(row(f'{J}::J11').replace('| r1', '|r1', 1))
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
        for ref in (TEST, f'{J}::J11', f'{CONF}::two_phase_submit', 'tests/core_routes/kit_checks.py::K72 Claude runs'):
            self.assertTrue(any('does not run on the production entry' in e for e in errors(shown(ref), None)), ref)
        self.assertTrue(any('name it in the production cell' in e for e in errors(row(S1), None)))
        for ref in (f'{J}::J2 codex: the production entry goes on after its worker is killed',
                    'tests/core_routes/kit_checks.py::K84 a file an answer names arrives in the topic, a stopped one is told'):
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
        for said in ('telegram:7#1', 'telegram:5/7', 'telegram:5/7#0', 'telegram:07', 'telegram:0', 'telegram:٧', 'telegram:+7',
                     'https://github.com/a/b/issues/1#issuecomment-02'):
            self.assertTrue(errors(row(decision=f'2026-12-23 {said} set'), None), said)
        self.assertEqual(errors(row(decision='2026-12-23 https://github.com/a/b/issues/1#issuecomment-2 class, set'), None), [])
        one = '\n'.join(row(rid=r, decision=f'2026-12-23 https://github.com/a/b/{kind}/1#issuecomment-2 set')
                        for r, kind in (('r1', 'issues'), ('r2', 'pull')))
        self.assertTrue(any('one word decides one row' in e for e in errors(one, None)))
        for a, b, fine in (('5/7#1', '5/7#2', True), ('5/7#1', '6/7#1', False), ('7', '5/7#1', False), ('5/7#1', '7', False)):
            two = '\n'.join(row(rid=r, decision=f'2026-12-23 telegram:{c} set') for r, c in (('r1', a), ('r2', b)))
            self.assertEqual(not any('one word decides one row' in e for e in errors(two, None)), fine, (a, b))
        bulk = '\n'.join(row(rid=r, decision=SAID + 'set') for r in ('r1', 'r2'))
        self.assertTrue(any('one word decides one row' in e for e in errors(bulk, None)))

    def test_a_message_of_the_app_decides_one_row(self):
        said = 'daimonapp:11111111-2222-5333-8444-555555555555'
        for bad in ('daimonapp:', 'daimonapp:7', said[:-1], said + '5', said.replace('-', ''), said.replace('8444', '4444'),
                    said.replace('5333', '0333'), said.replace('1111-', '111A-'), said.replace('1111-', '111g-'), said + '#1', 'app:' + said[10:]):
            self.assertTrue(errors(row(decision=f'2026-12-23 {bad} set'), None), bad)
        self.assertEqual(errors(row(decision=f'2026-12-23 {said} set'), None), [])
        for other, fine in ((said, False), (said.replace('1111-', '1112-'), True), ('telegram:7', True)):
            two = '\n'.join(row(rid=r, decision=f'2026-12-23 {c} set') for r, c in (('r1', said), ('r2', other)))
            self.assertEqual(not any('one word decides one row' in e for e in errors(two, None)), fine, other)
        # Nor is it a new word once the base cites it, in any row.
        base = shown(S1, settings='voice') + '\n' + row(rid='r2', decision=f'2026-12-22 {said} set')
        self.assertTrue(gate.compare(base, shown(S1, decision=f'2026-12-23 {said} set') + '\n' + row(rid='r2')))
        self.assertEqual(gate.compare(shown(S1, settings='voice'), shown(S1, decision=f'2026-12-23 {said} set')), [])

    def test_the_catalog_grants_no_move(self):
        self.assertTrue(any('want `YYYY' in e for e in errors(row(decision=SAID + 'move'), None)))
        # One change that hands a citation of the base to another row, and one
        # that adds to the same row's, on the catalog itself.
        text = gate.CATALOG.read_text()

        def deciding(rid, decision):
            [line] = [x for x in text.splitlines() if x.startswith(f'| {rid} |')]
            return text.replace(line, line.rsplit(' | ', 1)[0] + f' | {decision} |')
        self.assertEqual(gate.check(text=deciding('tg-voice-ingress', '2026-12-22 telegram:123 set'))[0], [])
        for rid in ('h-claude-sdk', 'tg-voice-ingress'):
            got = gate.check(text=deciding(rid, '2026-12-22 telegram:123 set, move'))[0]
            self.assertTrue(len(got) == 1 and f'{rid}: decision' in got[0], got)

    def test_a_case_is_named_whole(self):
        path, name = S1.split('::')
        passed = {'j_reactions': {name, 'R4 a 429 holds every write; the answer goes first'}}
        for case in (' ', '  ', '-', 'R', 'R1', 'R1 received', name + ' ', ' ' + name, 'R1 another name'):
            ref = f'{path}::{case}'
            self.assertTrue(errors(shown(ref), None) and errors(shown(ref), passed), repr(case))
            self.assertTrue(errors(row(ref), passed), repr(case))
        self.assertEqual(errors(shown(S1), passed), [])
        # A literal of the suite that is no case of it does not pass either.
        for case in ('answered', 'daimon-entry'):
            self.assertTrue(errors(shown(f'{path}::{case}'), passed), case)

    def test_a_production_scenario_is_one_case_not_a_family(self):
        ran = {'journeys': {f'J2 {r}' for r in gate.V1_ROUTES}}
        self.assertTrue(any('names no route' in e for e in errors(shown(f'{J}::J2'), ran)))

    def test_a_row_says_given_when_then(self):
        for said in ('', '—', 'z', 'Given x, when y'):
            self.assertTrue(any('does not say' in e for e in errors(shown(S1).replace('Given x, when y, then z', said), None)), said)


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
        self.loses(row(TEST), lambda **k: row(f'{J}::J11', **k), 'scenario')
        # Nor does the same case under another surface.
        web = f'telegram: `{S1}`<br>web: `{S2}`'
        self.loses(row(production=web), lambda **k: row(production=f'telegram: `{S2}`<br>web: `{S1}`', **k), 'scenario')
        # A renamed case does.
        renamed = TEST.replace('every original kept', 'an earlier name')
        self.assertEqual(gate.compare(row(renamed), row(TEST)), [])
        self.assertTrue(gate.compare(row(renamed), row()))

    def test_open_parts_do_not_grow_nor_close_by_themselves(self):
        self.loses(row(), lambda **k: row(still='a', **k), 'open')
        self.loses(row(still='a'), lambda **k: row(still='a; b', **k), 'open')
        kept = f'telegram: `{S1}`'
        self.loses(row(still='a', production=kept), lambda **k: row(production=kept, **k), 'open')

    def test_an_open_part_may_become_the_surface_that_lacks_it(self):
        kept = f'telegram: `{S1}`'
        old, new = row(still='a', production=kept), row(production=f'{kept}<br>matrix: missing')
        self.assertEqual(gate.compare(old, new), [])
        self.assertTrue(any('production on matrix' in line and 'missing' in line for line in gate.claims(old, new)))
        # One surface is of one part, and one that the row named already says nothing new.
        self.loses(row(still='a; b', production=kept), lambda **k: row(production=f'{kept}<br>matrix: missing', **k), 'open')
        named = f'{kept}<br>matrix: missing'
        self.loses(row(still='a', production=named), lambda **k: row(production=named, **k), 'open')

    def test_a_shown_row_does_not_go_missing(self):
        got = gate.compare(shown(S1), row(production=f'telegram: `{S1}`<br>web: missing'))
        self.assertTrue(any('was shown' in e for e in got))

    def test_a_reviewer_is_told_what_a_change_claims(self):
        self.assertEqual(gate.claims(shown(S1), shown(S1)), [])
        self.assertIn('typing while it works', gate.claims(row(), shown(S1))[0])
        # Also from shown to shown, for whatever the row says or rests on.
        head = shown(S1)
        for change, cell in ((head.replace('then z', 'then nothing much'), 'statement'), (head.replace('| owner |', '| nobody |'), 'owner'),
                             (shown(S2), 'production on telegram'), (shown(S1, surface='web'), 'production on web'),
                             (shown(S1, ref=TEST), 'test scenarios'), (shown(S1, used='none'), 'used'),
                             (shown(S1, settings='alerts'), 'set'), (shown(S1, S2), 'production on telegram')):
            for a, b in ((head, change), (change, head)):
                self.assertTrue(any(f'(shown) changes its {cell}' in c for c in gate.claims(a, b)), cell)
        self.assertIn('telegram:7', gate.claims(row(), row(decision=SAID + 'set'))[0])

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

    def test_a_message_the_base_cites_is_no_new_decision(self):
        # The base keeps `voice` under message 123; only the date changes.
        old = '2026-12-22 telegram:123 set'
        base = shown(S1, settings='voice', decision=old)
        for said in (old, '2026-12-23 telegram:123 set', '2026-12-22 telegram:123 set, used'):
            self.assertTrue(gate.compare(base, shown(S1, decision=said)), said)
        self.assertEqual(gate.compare(base, shown(S1, decision='2026-12-22 telegram:124 set')), [])
        # Nor is one another row cites, nor the other link of a comment.
        two = row(rid='r2', decision=old) + '\n' + shown(S1, settings='voice')
        self.assertTrue(gate.compare(two, row(rid='r2') + '\n' + shown(S1, decision='2026-12-23 telegram:123 set')))
        link = '2026-12-22 https://github.com/a/b/{}/1#issuecomment-2 set'
        self.assertTrue(gate.compare(shown(S1, settings='voice', decision=link.format('issues')),
                                     shown(S1, decision=link.format('pull'))))

    def test_the_catalog_before_the_gate_freezes_what_was_missing(self):
        old = f'{gate.OLD_HEADER}\n{gate.OLD_RULE}\n| r1 | s | o | keep | N | core | `{TEST}` | — |'
        self.assertEqual(gate.compare(old, row(TEST) + '\n' + row(rid='r2')), [])
        for lost in (row(), row(TEST, cls='drop'), row(TEST, rid='r2')):
            self.assertTrue(gate.compare(old, lost))


class TextSuites(unittest.TestCase):
    """What a change that does not touch `text` is not asked for."""
    JOBS = ("on: x\njobs:\n  scope:\n    runs-on: x\n"
            "  text-io-a:\n    needs: scope\n    if: needs.scope.outputs.text == 'true'\n    steps:\n"
            '      - run: a 2>&1 | python3 -B scripts/v1_ran.py "$T/a.txt" j_a\n'
            '      - run: b 2>&1 | python3 -B scripts/v1_ran.py "$T/a.txt" both\n'
            "  core:\n    steps:\n"
            '      - run: b 2>&1 | python3 -B scripts/v1_ran.py "$T/c.txt" both\n'
            '      - run: c 2>&1 | python3 -B scripts/v1_ran.py "$T/c.txt" j_c\n')

    def test_only_what_no_other_job_records_is_left_out(self):
        self.assertEqual(gate.text_suites(self.JOBS), {'j_a'})

    def test_another_condition_leaves_nothing_out(self):
        for other in ("needs.scope.outputs.text == 'true' && x", "needs.scope.outputs.audio == 'true'", 'always()'):
            self.assertEqual(gate.text_suites(self.JOBS.replace("needs.scope.outputs.text == 'true'", other)), set())

    def test_a_suite_added_to_a_text_job_is_left_out_by_itself(self):
        found = gate.text_suites(gate.WORKFLOW.read_text())
        self.assertIn('j_stop_all', found)
        self.assertFalse(found & {'cargo', 'conformance', 'journeys', 'claude_checks', 'pool_checks', 'dashboard_alerts_io'})

    def test_the_gate_waits_for_every_job_that_records(self):
        text = gate.WORKFLOW.read_text()
        jobs = {j.split(':', 1)[0]: j for j in re.split(r'(?m)^  (?=[\w-]+:$)', text.split('\njobs:\n', 1)[1])}
        needs = set(re.search(r'(?m)^    needs: \[(.+)\]$', jobs['v1-acceptance'])[1].split(', '))
        self.assertLessEqual({n for n, j in jobs.items() if 'scripts/v1_ran.py "' in j}, needs)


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
