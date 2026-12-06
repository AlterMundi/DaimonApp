#!/usr/bin/env python3
"""Shared team board across Gateway work sessions (coordinator pattern).

Alpha coordinates: it creates board tasks under the human original and hands a
brief to Beta with session_request. Beta claims and settles a task through the
same interaction_controller envelope every harness uses. Native turns are
simulated; no paid model call.
"""
import pathlib
import sys

from session_requests_io import Sessions


def board(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.admit('/self#Alpha Coordinate the parser work and use Beta as a worker.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        ok, caps = j.tool(7, 'capabilities', {})
        assert ok and {'team_tasks', 'team_task_create', 'team_task_claim', 'team_task_update'} <= set(caps['operations'])
        assert 'team_task_release' not in caps['operations']
        parent = j.instructions(7)[0][0]
        ok, made = j.tool(7, 'team_task_create', {'parent_instruction': 'not-this-turn', 'subject': 'x', 'description': 'y'})
        assert ok and made['kind'] == 'team_task_rejected'
        ok, research = j.tool(7, 'team_task_create', {'parent_instruction': parent, 'subject': 'Map parser',
                                                       'description': 'Report parser entry points; do not edit.'})
        assert ok and research['task']['id'] == 1 and research['task']['created_by'] == 't7', research
        ok, impl = j.tool(7, 'team_task_create', {'parent_instruction': parent, 'subject': 'Fix parser',
                                                   'description': 'Apply the synthesized spec.', 'blocked_by': [1]})
        assert ok and impl['task']['blocked_by'] == [1]
        # Hand the brief to the worker session; the board itself starts no work.
        j.request()
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        ok, listed = j.tool(8, 'team_tasks', {})
        assert ok and [t['claimable'] for t in listed['tasks']] == [True, False], listed
        ok, blocked = j.tool(8, 'team_task_claim', {'id': 2})
        assert ok and blocked['reason'] == 'blocked'
        ok, claim = j.tool(8, 'team_task_claim', {'id': 1})
        assert ok and claim['claimed'] and claim['task']['owner'] == 't8'
        ok, taken = j.tool(7, 'team_task_claim', {'id': 1})
        assert ok and taken['reason'] == 'already_claimed'
        rev = claim['task']['revision']
        ok, foreign = j.tool(7, 'team_task_update', {'id': 1, 'revision': rev, 'status': 'completed', 'result': 'x'})
        assert ok and foreign['reason'] == 'not_owner'
        ok, done = j.tool(8, 'team_task_update', {'id': 1, 'revision': rev, 'status': 'completed',
                                                  'result': 'Entry points: parse(), lex().'})
        assert ok and done['updated'] and done['task']['status'] == 'completed'
        ok, listed = j.tool(7, 'team_tasks', {'status': 'pending'})
        assert ok and [t['id'] for t in listed['tasks']] == [2] and listed['tasks'][0]['claimable']
        ok, read = j.tool(7, 'team_task', {'id': 1})
        assert ok and read['task']['result'] == 'Entry points: parse(), lex().'
        print('PASS team board: parent-bound creation, blocked/claimed/owner refusals, revisioned settlement across sessions')
    finally:
        j.close()


if __name__ == '__main__':
    board(str(pathlib.Path(sys.argv[1]).resolve()))
