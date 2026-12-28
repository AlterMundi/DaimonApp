#!/usr/bin/env python3
"""R4 for every M3 route: the conformance suite (A.4) on each production
adapter under its declared profile, with its native fixture harness.

usage: conformance.py TARGET_DIR [--json OUT] [--jobs N] [route...]
(the routes of ROUTES by default; NAMED_ROUTES only when named)
Exit 0 only when every applicable case passed on every route.
"""
import concurrent.futures
import json
import pathlib
import subprocess
import sys
import tempfile

from routes import ALL_ROUTES, ROUTES, adapter_args, program


def run(target, route):
    # Its own directory: two runs at once must not read each other's results.
    with tempfile.TemporaryDirectory(prefix='daimon-conformance-') as private:
        out = pathlib.Path(private) / 'results.json'
        cmd = [str(pathlib.Path(target) / 'daimon-conformance'), '--adapter', program(target, route),
               '--profile', ALL_ROUTES[route][1], '--json', str(out)]
        for a in adapter_args(route, target=target):
            cmd += ['--adapter-arg', a]
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        results = json.loads(out.read_text()) if out.exists() else []
    return route, r.returncode, results, r.stdout


def main():
    args = sys.argv[1:]
    target = args.pop(0)
    report = None
    if '--json' in args:
        i = args.index('--json')
        report = args[i + 1]
        del args[i:i + 2]
    jobs = 2
    if '--jobs' in args:
        i = args.index('--jobs')
        jobs = int(args[i + 1])
        del args[i:i + 2]
    routes = args or list(ROUTES)
    summary, failed = {}, False
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for route, code, results, text in pool.map(lambda r: run(target, r), routes):
            counts = {s: sum(1 for x in results if x['status'] == s) for s in ('passed', 'failed', 'skipped')}
            summary[route] = {'profile': ALL_ROUTES[route][1], **counts,
                              'failures': {x['case']: (x.get('detail') or '')[:400] for x in results if x['status'] == 'failed'}}
            bad = code != 0 or counts['failed'] or not results
            failed |= bool(bad)
            # A route's summary is not a case: only `PASS route case` names one (scripts/v1_ran.py).
            print(f"ROUTE {route:16} {'FAILED' if bad else 'ok'} passed {counts['passed']:2} failed {counts['failed']:2} skipped {counts['skipped']:2}", flush=True)
            for x in results:
                if x['status'] in ('passed', 'skipped'):
                    print(f"{'PASS' if x['status'] == 'passed' else 'SKIP'} {route} {x['case']}", flush=True)
            if bad:
                print('failed:', ', '.join(summary[route]['failures']) or 'the suite itself')
                print(text[-4000:])
    if report:
        pathlib.Path(report).write_text(json.dumps(summary, indent=1))
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
