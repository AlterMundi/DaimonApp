"""Qualify a release switch while a worker is still using its old package."""

import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import unittest


LAUNCHER = Path(__file__).resolve().parents[1] / "scripts" / "selected_worker.py"
WORKER = """from pathlib import Path
import sys

print(sys.argv[1], flush=True)
sys.stdin.readline()
print(Path(__file__).with_name('release.txt').read_text(), flush=True)
"""


class WorkerReleaseTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.selector = self.root / "selected"
        for version in ("v1", "v2"):
            release = self.root / version
            release.mkdir()
            (release / "worker.py").write_text(WORKER)
            (release / "release.txt").write_text(version)
            (release / "preflight.py").write_text("import sys\nraise SystemExit(int(sys.argv[1]))\n")

    def publish(self, target):
        pending = self.root / "selection-new"
        pending.symlink_to(target)
        os.replace(pending, self.selector)

    def command(self, entry="worker.py"):
        return [sys.executable, str(LAUNCHER), str(self.selector), sys.executable,
                entry, "same-attempt"]

    def activate(self, expected, next_release, status=0):
        return subprocess.run(
            [sys.executable, str(LAUNCHER), "--activate", str(self.selector),
             expected, next_release, sys.executable, "preflight.py", str(status)],
            capture_output=True, timeout=4,
        )

    def receive(self, worker):
        self.assertTrue(select.select([worker.stdout], [], [], 4)[0])
        return worker.stdout.readline().strip()

    def finish(self, worker):
        worker.stdin.write("finish\n")
        worker.stdin.flush()
        result = self.receive(worker)
        self.assertEqual(worker.wait(timeout=4), 0)
        return result

    def test_cut_and_rollback_keep_running_processes_pinned(self):
        self.publish("v1")
        with subprocess.Popen(self.command(), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) as original:
            try:
                self.assertEqual(self.receive(original), "same-attempt")
                activated = self.activate("v1", "v2")
                self.assertEqual(activated.returncode, 0, activated.stderr)
                self.assertEqual(activated.stdout.strip(), b"v2")
                successor = subprocess.run(self.command(), input="finish\n", text=True,
                                           capture_output=True, check=True, timeout=4)
                self.assertEqual(successor.stdout.splitlines(), ["same-attempt", "v2"])
                self.assertEqual(self.finish(original), "v1")
                self.assertEqual(self.activate("v2", "v1").returncode, 0)
                rollback = subprocess.run(self.command(), input="finish\n", text=True,
                                          capture_output=True, check=True, timeout=4)
                self.assertEqual(rollback.stdout.splitlines(), ["same-attempt", "v1"])
            finally:
                if original.poll() is None:
                    original.kill()

    def test_refuses_external_release_and_symlinked_entry(self):
        self.publish("v1")
        (self.root / "v1" / "alias.py").symlink_to("../v2/worker.py")
        escaped_entry = subprocess.run(self.command("alias.py"), capture_output=True, timeout=4)
        self.assertEqual(escaped_entry.returncode, 1)
        self.assertEqual(escaped_entry.stdout, b"")
        self.publish("..")
        escaped_release = subprocess.run(self.command(), capture_output=True, timeout=4)
        self.assertEqual(escaped_release.returncode, 1)
        self.assertEqual(escaped_release.stdout, b"")

    def test_failure_or_stale_selection_keeps_current_release(self):
        self.publish("v1")
        self.assertNotEqual(self.activate("v1", "v2", status=5).returncode, 0)
        self.assertEqual(os.readlink(self.selector), "v1")
        self.assertNotEqual(self.activate("v2", "v1").returncode, 0)
        self.assertEqual(os.readlink(self.selector), "v1")


if __name__ == "__main__":
    unittest.main()
