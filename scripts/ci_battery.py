#!/usr/bin/env python3
"""How much of .github/workflows/ci.yml a run does: what ships together is tested together, once.

  quick   a draft: what is short and needs no built executable. `text` and `v1-acceptance` end red, so nothing merges on it.
  full    a pull request that is ready, and a push to master that nothing below spares: every production scenario.
  reused  a push to master of the very merge that a full, green run of its pull request tested: it points to that run.

  ci_battery.py decide        the scope job: what of the changed files (its scope step, in $SCOPE) this run does
  ci_battery.py reuse RUN OUT the acceptance record of this commit, from the one of the run that tested it

Any doubt about a push runs the whole.
"""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance  # noqa: E402


def outputs(battery, scope):
    """The jobs' own conditions. `scope` is what the changed files select."""
    # The caches that every branch restores are the ones that master saves, and they go by the dependencies.
    caches = battery == 'reused' and scope['dependencies']
    full, quick = battery == 'full', battery == 'quick'
    return {'battery': battery, 'text': full, 'build': full or caches, 'units': full or caches or quick and scope['text'],
            'core': full or caches or quick and scope['core'], 'activity': full or quick and scope['activity'],
            'audio': full and scope['audio'] or quick and scope['audio_own'],
            'matrix_host': not battery == 'reused' and scope['matrix_host']}


def decide(event, draft, find):
    """(battery, run that tested it, why). `find` looks for that run, and raises ValueError with the reason when there is none."""
    if event != 'push':
        return ('quick', '', 'the pull request is a draft') if draft else ('full', '', 'the pull request is ready')
    try:
        run = find()
        return 'reused', run, f'this same merge passed whole in run {run}'
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as e:
        return 'full', '', f'nothing spares it: {e}'


def fits(record, merge):
    """Whether a complete run tested this merge: the same tree, made of the same two commits."""
    return record.get('schema') == v1_acceptance.RECORD and record.get('complete') is True \
        and all(record.get(k) == merge[k] for k in ('tree', 'parents'))


def tested(merge, before, runs, record, wait=time.sleep):
    """The pull request's run that tested `merge`."""
    if len(merge['parents']) != 2 or merge['parents'][0] != before:
        raise ValueError('the push is not one merge on what master was')
    for _ in range(8):   # its last seconds, when it merges as soon as it is green
        found = runs(merge['parents'][1])
        for run in found:
            if run['conclusion'] == 'success' and run['head_repository']['full_name'] == run['repository']['full_name'] and fits(record(run['id']) or {}, merge):
                return run['id']
        if all(run['status'] == 'completed' for run in found):
            break
        wait(15)
    raise ValueError('no green whole run of its pull request tested this tree on this base')


def gh(*args):
    return subprocess.run(['gh', *args], check=True, capture_output=True, text=True, timeout=60).stdout


def runs(head):
    return json.loads(gh('api', f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/workflows/ci.yml/runs?event=pull_request&per_page=100&head_sha={head}"))['workflow_runs']


def record(run):
    """The acceptance record of a run, or None: a run that was not whole, or is too old, has none."""
    with tempfile.TemporaryDirectory() as d:
        try:
            gh('run', 'download', str(run), '-R', os.environ['GITHUB_REPOSITORY'], '-n', 'v1-acceptance-record', '-D', d)
            return json.loads(pathlib.Path(d, 'v1-acceptance-record.json').read_text())
        except (subprocess.CalledProcessError, OSError, ValueError):
            return None


def reused(got, merge, commit, run):
    """What is true of `commit`: it was not tested itself, its same merge was, in `run`."""
    if not fits(got or {}, merge):
        raise ValueError(f'the record of run {run} is not of this merge')
    return {**got, 'commit': commit, 'tested_in': {'run': int(run), 'commit': got['commit']}}


def main():
    merge = v1_acceptance.merge('HEAD')
    if sys.argv[1] == 'reuse':
        run, out = sys.argv[2:]
        pathlib.Path(out).write_text(json.dumps(reused(record(run), merge, v1_acceptance.git('rev-parse', 'HEAD').strip(), run), indent=1) + '\n')
        return
    battery, run, why = decide(os.environ['GITHUB_EVENT_NAME'], os.environ['DRAFT'] == 'true',
                               lambda: tested(merge, os.environ['BASE_SHA'], runs, record))
    scope = {k: v == 'true' for k, v in json.loads(os.environ['SCOPE']).items()}
    print(f'::notice::{battery}: {why}')
    with open(os.environ['GITHUB_OUTPUT'], 'a') as f:
        for k, v in {**outputs(battery, scope), 'run': run}.items():
            f.write(f'{k}={str(v).lower()}\n')


if __name__ == '__main__':
    main()
