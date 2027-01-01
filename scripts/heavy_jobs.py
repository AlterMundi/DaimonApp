#!/usr/bin/env python3
"""The jobs of heavy-jobs.json, on a rented machine. What they run is what .github/workflows/ci.yml says: no list of checks here.

  heavy_jobs.py ci LANE...        jobs of ci.yml side by side, each in its own copy of the tree; LANE is JOB or JOB/PART
  heavy_jobs.py script            heavy-script.sh of this commit, at the root of the tree
  heavy_jobs.py build             for such a script: target/debug with the programs of the new core and its adapters, and
                                  target/release/telecodex, as CI builds them
  heavy_jobs.py submit COMMIT FILE [OWNER]
                                  on the host of the queue: FILE as the heavy-script.sh of a commit made on top of COMMIT,
                                  that touches no branch, and its submission. COMMIT can be older than these files:
                                  they go with it

In $HEAVY_QUEUE_OUT: summary.txt, the log of each lane, and the cases that passed as CI keeps them (v1-ran-*.txt).
After a failure the later steps still run, so that one run tells everything.
"""
import concurrent.futures
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = 'https://github.com/AlterMundi/DaimonApp'
# Lines of ci.yml that cannot run on such a machine: they are left out and named in the summary, and their step is IN PART, not passed.
MANAGER = 'needs the systemd manager of a user and a cgroup to write in; the machine has no systemd and its cgroups are read-only'
NOT_THERE = {
    'loginctl enable-linger': '', 'systemctl --user show': '',   # what prepares the ones below
    'tests/core_journeys/j_unit.py': MANAGER, 'scripts/topic/quiet_stop_test.py': MANAGER, 'scripts/topic/stop_matrix_test.py': MANAGER,
    'tests/core_routes/unit_leases.py': MANAGER, 'tests/core_routes/project_crossing.py': MANAGER,
    'tests/core_routes/heard_crossing.py': MANAGER,
}
LOCK = threading.Lock()


def git(*args, cwd=ROOT, **more):
    return subprocess.run(['git', *args], cwd=cwd, check=True, text=True, stdout=subprocess.PIPE, **more).stdout.strip()


def tell(text):
    with LOCK:
        print(text, flush=True)
        with open(Path(os.environ['HEAVY_QUEUE_OUT'], 'summary.txt'), 'a') as f:
            f.write(text + '\n')


def value(expression, names):
    """An expression of GitHub Actions, of the few kinds these jobs use."""
    words = re.sub(r"'[^']*'|[a-z_]+(?:\.[\w-]+)+", lambda m: m[0] if m[0][0] == "'" else repr(names.get(m[0], '')), expression)
    return eval(words.replace('&&', ' and ').replace('||', ' or '), {'__builtins__': {}})


def fill(text, names):
    return re.sub(r'\$\{\{(.*?)\}\}', lambda m: str(value(m[1].strip(), names)), str(text))


class Lane:
    def __init__(self, name, tree):
        import yaml
        self.name, self.tree = name, tree
        job, _, part = name.partition('/')
        self.job = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs'][job]
        self.temp = Path(tempfile.mkdtemp(prefix='l-', dir='/tmp'))   # short: the tests make sockets below it
        # `battery`: ci.yml leaves the long steps out of a draft; a run here has them, or they would not run and nobody would say so.
        self.names = {'needs.scope.outputs.battery': 'full', 'matrix.part': part, 'runner.temp': str(self.temp), 'github.sha': git('rev-parse', 'HEAD'),
                      'github.event.before': git('ls-remote', PUBLIC, 'refs/heads/master').split()[0]}
        self.names |= {f'env.{k}': str(v) for k, v in self.job.get('env', {}).items()}
        self.failed = 0

    def steps(self):
        return [s for s in self.job['steps'] if value(str(s.get('if', "'yes'")), self.names)]

    def prepare(self):
        """What the machine of a CI job has of its own: its folder for temporary files, its Python, its CODEX_HOME."""
        python = next((s['with']['python-version'] for s in self.steps() if 'setup-python' in s.get('uses', '')), '3.12')
        subprocess.run(['uv', 'venv', '-q', '--seed', '--python', python, str(self.temp / 'python')], check=True)
        env = {k: v for k, v in os.environ.items() if k not in ('PYTHONPATH', 'XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS', 'PIP_LOG')}
        self.env = env | {
            'PIP_CONFIG_FILE': '/dev/null',   # the machine's names a log that only root writes: each line of it became an error of 40
            'PATH': f"{self.temp}/python/bin:{Path.home()}/.cargo/bin:/usr/local/bin:/usr/bin:/bin", 'TMPDIR': str(self.temp), 'RUNNER_TEMP': str(self.temp),
            'GITHUB_STEP_SUMMARY': str(self.temp / 'step-summary'), 'CODEX_HOME': str(self.temp / 'codex-home'), 'USER': Path.home().name,
            'CARGO_TERM_COLOR': 'never', 'CARGO_INCREMENTAL': '0'} | {k: fill(v, self.names) for k, v in self.job.get('env', {}).items()}
        (self.temp / 'codex-home').mkdir()

    def step(self, s, log):
        left = 0
        name = s.get('name') or s.get('run', '').strip().split('\n')[0] or s['uses']
        if 'run' not in s:
            at = s.get('with', {})
            if 'repository' not in at:
                return   # the toolchain, the caches and the artifacts: the machine and the builds before the lanes are those
            script = f"git init -q {at['path']} && cd {at['path']} && git fetch -q --depth 1 https://github.com/{at['repository']} {at['ref']} && git checkout -q --detach FETCH_HEAD"
        else:
            lines = fill(s['run'], self.names).split('\n')
            for line in lines:
                for key, why in NOT_THERE.items():
                    if why and key in line:
                        left += 1
                        tell(f'NOT RUN  {self.name}: {line.strip()[:110]}: {why}')
            lines = [x for x in lines if not any(key in x for key in NOT_THERE)]
            if not any(x.strip() and not re.match(r'\s*(set|export|#)', x) for x in lines):
                return
            script = '\n'.join(lines)
        log.write(f'\n##### {name}\n')
        log.flush()
        began = time.time()
        code = subprocess.run(['bash', '-e', '-c', script], cwd=self.tree, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                              env=self.env | {k: fill(v, self.names) for k, v in s.get('env', {}).items()}).returncode
        if code and not s.get('continue-on-error'):
            self.failed += 1
        tell(f"{f'FAILED {code}' if code else 'IN PART' if left else 'passed '}  {self.name}: {name}  {(time.time() - began) / 60:.1f} min")

    def run(self, only=''):
        self.prepare()
        out = Path(os.environ['HEAVY_QUEUE_OUT'])
        with open(out / f"{self.name.replace('/', '-')}.log", 'a') as log:
            for s in self.steps():
                if only in s.get('run', ''):
                    self.step(s, log)
        for ran in self.temp.glob('v1-ran-*.txt'):
            shutil.copy(ran, out / f"{ran.stem}-{self.name.partition('/')[2] or 'all'}.txt")
        return self.failed


def build(lanes):
    """The programs that several lanes use, compiled once here; the copies of this tree bring them."""
    git('remote', 'set-url', 'origin', PUBLIC)
    failed = 0
    if any('core-routes' in x or 'text-io' in x for x in lanes):
        failed += Lane('core-routes/build', ROOT).run('cargo build --locked -p daimon-adapter-reference')
    if any('text-io' in x for x in lanes):
        failed += Lane('text-build', ROOT).run()
    return failed


def ci(lanes):
    if build(lanes):
        return 1
    copies = {x: ROOT if len(lanes) == 1 else ROOT.with_name('lane-' + x.replace('/', '-')) for x in lanes}
    for tree in set(copies.values()) - {ROOT}:
        shutil.rmtree(tree, ignore_errors=True)
        subprocess.run(['cp', '-a', '--reflink=auto', str(ROOT), str(tree)], check=True)
    with concurrent.futures.ThreadPoolExecutor(len(lanes)) as pool:
        done = [pool.submit(Lane(x, tree).run) for x, tree in copies.items()]
        return int(any([d.result() for d in done]))


def script():
    path = ROOT / 'heavy-script.sh'
    if not path.exists():
        sys.exit('this commit has no heavy-script.sh: see scripts/heavy_jobs.py')
    lane = Lane('core-routes/script', ROOT)   # for its environment
    lane.prepare()
    return subprocess.run(['bash', str(path)], cwd=ROOT, env=lane.env).returncode


def submit(commit, path, owner='DaimonApp'):
    index = {**os.environ, 'GIT_INDEX_FILE': f'/tmp/heavy-script-{os.getpid()}'}
    try:
        git('read-tree', commit, env=index)
        files = {name: ROOT / name for name in ('heavy-jobs.json', 'scripts/heavy_jobs.py', 'scripts/heavy_setup.sh')} | {'heavy-script.sh': Path(path).resolve()}
        for name, at in files.items():
            git('update-index', '--add', '--cacheinfo', f"100644,{git('hash-object', '-w', str(at))},{name}", env=index)
        made = git('commit-tree', git('write-tree', env=index), '-p', git('rev-parse', f'{commit}^{{commit}}'), '-m', 'A script for heavy-queue, on no branch')
    finally:
        Path(index['GIT_INDEX_FILE']).unlink(missing_ok=True)
    return subprocess.run(['heavy-queue', 'submit', 'script', '--commit', made, '--repo', str(ROOT), '--owner', owner]).returncode


if __name__ == '__main__':
    do = {'ci': lambda *lanes: ci(lanes), 'build': lambda: build(['core-routes', 'text-io']), 'script': script, 'submit': submit}.get(sys.argv[1] if len(sys.argv) > 1 else '')
    sys.exit(do(*sys.argv[2:]) if do else __doc__)
