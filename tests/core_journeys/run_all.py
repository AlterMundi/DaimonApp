#!/usr/bin/env python3
"""Runs every core journey against the test entry (core-spec §2.1, M2 and
M4 gates). With CORE_JOURNEY_ENGINE=new every entry point resolves the owner
from the engine flag set to the new engine; j_flip.py runs two entries
around one flag store either way.

usage: run_all.py <daimon-test-entry> <daimon-reference-adapter>
Each journey is a separate process; all run, every failure is reported.
"""
import concurrent.futures
import pathlib
import subprocess
import sys
import tempfile

import run_scope

run_scope.isolate('core-journeys')  # the journeys join this run (one group, one TMPDIR)

HERE = pathlib.Path(__file__).parent
JOURNEYS = ['j01_originals.py', 'j02_faults.py', 'j03_steer.py', 'j04_answers.py', 'j05_j07_goals_stop.py', 'j06_attention.py', 'j16_first_delivery.py', 'j17_rate_limit.py', 'j_files.py', 'j_files_in.py', 'j_daily_report.py', 'j_flip.py', 'j_direct.py', 'j_held.py', 'j_topic_goal.py', 'j_integradora.py', 'j_commissions.py', 'j_goal_resume.py', 'j_emulated_steer.py', 'j_leases.py', 'j_topics.py', 'j_renew_session.py', 'j_human_renew.py', 'j_session_change.py', 'j_switch_harness.py', 'j_sessions.py', 'j_reactions.py', 'j_entry_alerts.py', 'j_entry_commands.py', 'j_everyday.py', 'j_progress.py']


BINARIES = [str(pathlib.Path(p).resolve()) for p in sys.argv[1:3]]


def one(name):
    # Output goes to a file, not a pipe: a process a journey leaves behind can
    # then never hold run_all.py open after the journey has exited (#1823).
    with tempfile.TemporaryFile('w+') as out:
        r = subprocess.run([sys.executable, '-B', str(HERE / name), *BINARIES], stdout=out, stderr=subprocess.STDOUT, text=True, cwd=HERE)
        out.seek(0)
        r.stdout = out.read()
    return name, r


failed = False
with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
    for name, r in pool.map(one, JOURNEYS):
        print(f'== {name}: exit {r.returncode}')
        print(r.stdout, end='')
        failed |= r.returncode != 0
sys.exit(1 if failed else 0)
