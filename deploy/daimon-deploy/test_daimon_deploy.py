"""Unit tests for daimon-deploy (standard library only)."""
import datetime
import os
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import daimon_deploy as dd  # noqa: E402


class Tags(unittest.TestCase):
    def test_next_tag_counts_per_day(self):
        day = datetime.date(2026, 12, 6)
        self.assertEqual(dd.next_tag([], day), "gateway-2026.12.06.1")
        self.assertEqual(dd.next_tag(["gateway-2026.12.06.1", "gateway-2026.12.06.3", "gateway-2026.12.05.9"], day),
                         "gateway-2026.12.06.4")

    def test_tag_pattern(self):
        self.assertTrue(dd.TAG_RE.match("gateway-2026.12.06.2"))
        for bad in ("v1.0", "gateway-2026.12.06", "gateway-latest", "../gateway-2026.12.06.1"):
            self.assertIsNone(dd.TAG_RE.match(bad))


class Templates(unittest.TestCase):
    def test_rebase_moves_repo_files_and_carries_the_rest(self):
        text = ('a = "/q/rel-1/adapters/claude/gateway-worker.mjs"\n'
                'b = "/q/rel-0/claude-owner-profile.json"\n'
                'c = "/q/rel-0/adapters/acp/gateway-worker.mjs"\n'
                'd = "/elsewhere/worker.py"\n')
        template, carried = dd.rebase_text(text, ["/q/rel-1", "/q/rel-0"], dd.RELEASE_TREES)
        self.assertIn('a = "@RELEASE@/adapters/claude/gateway-worker.mjs"', template)
        self.assertIn('b = "@RELEASE@/claude-owner-profile.json"', template)
        self.assertIn('c = "@RELEASE@/adapters/acp/gateway-worker.mjs"', template)
        self.assertIn('d = "/elsewhere/worker.py"', template)
        self.assertEqual(carried, {"claude-owner-profile.json": "/q/rel-0/claude-owner-profile.json"})
        self.assertEqual(dd.render(template, "/r/gateway-2026.12.06.1").count("/r/gateway-2026.12.06.1/"), 3)

    def test_longest_base_wins(self):
        template, _ = dd.rebase_text('x = "/q/rel-10/scripts/a.py"', ["/q/rel-1", "/q/rel-10"], dd.RELEASE_TREES)
        self.assertEqual(template, 'x = "@RELEASE@/scripts/a.py"')


class OutsideCopies(unittest.TestCase):
    def test_a_profile_serving_another_copy_of_a_release_file_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            release = root / "gateway-2026.12.06.4"
            (release / "scripts").mkdir(parents=True)
            (release / "scripts" / "matrix_operator.py").write_text("new\n")
            old = root / "profiles" / "scripts"
            old.mkdir(parents=True)
            (old / "matrix_operator.py").write_text("old\n")
            (root / "other.py").write_text("x\n")
            text = (f'a = ["/usr/bin/python3", "{old}/matrix_operator.py", "--binding", "/b.json"]\n'
                    f'b = ["{release}/scripts/matrix_operator.py"]\n'
                    f'c = "{root}/other.py"\n')
            found = dd.outside_release_copies(text, release, release)
            self.assertEqual(found, [{"path": f"{old}/matrix_operator.py",
                                      "release_file": "scripts/matrix_operator.py", "equal": False}])
            (old / "matrix_operator.py").write_text("new\n")
            self.assertTrue(dd.outside_release_copies(text, release, release)[0]["equal"])


class Drain(unittest.TestCase):
    def fake_clock(self):
        now = [0.0]
        return (lambda: now[0]), (lambda seconds: now.__setitem__(0, now[0] + seconds))

    def test_quiet_needs_two_quiet_samples(self):
        clock, sleep = self.fake_clock()
        samples = iter([{"turns": None}, {"turns": "7"}, {"turns": None}, {"turns": None}])
        mode, _ = dd.drain(lambda: next(samples), 10, clock=clock, sleep=sleep)
        self.assertEqual(mode, "quiet")

    def test_busy_past_the_bound_becomes_a_cut(self):
        clock, sleep = self.fake_clock()
        mode, last = dd.drain(lambda: {"turns": "12"}, 1, clock=clock, sleep=sleep)
        self.assertEqual((mode, last), ("cut", {"turns": "12"}))
        self.assertGreaterEqual(clock(), 60)

    def test_quiet_sample_reads_a_journal(self):
        with tempfile.TemporaryDirectory() as root:
            journal = Path(root) / "j.sqlite3"
            with sqlite3.connect(journal) as db:
                db.executescript("""
                  CREATE TABLE turns(id INTEGER, status TEXT, execution_harness TEXT, resident_attempt TEXT, session_id INTEGER);
                  CREATE TABLE native_collections(local_turn INTEGER, first_turn TEXT);
                  CREATE TABLE interaction_instructions(id TEXT, doc TEXT, phase TEXT, input_id TEXT);
                  CREATE TABLE incoming_updates(update_id INTEGER, turn_id INTEGER);
                  CREATE TABLE native_input_receipts(update_id INTEGER, native_turn TEXT);
                  CREATE TABLE gateway_goals(pending_dispatch INTEGER);
                  CREATE TABLE interaction_sources(id TEXT, channel TEXT);
                  INSERT INTO turns VALUES(5,'running','claude',NULL,63);
                """)
            consoles = Path(root) / "consoles"
            self.assertEqual(dd.quiet_sample(journal, consoles)["unresident_turns"], "5")
            (consoles / "63").mkdir(parents=True)
            (consoles / "63" / "turn-active").write_text("")
            self.assertFalse(any(dd.quiet_sample(journal, consoles).values()))


class Releases(unittest.TestCase):
    def test_gc_keeps_current_and_previous_and_archives_evidence(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            for n in range(1, 5):
                release = root / f"gateway-2026.12.06.{n}"
                (release / "receipts").mkdir(parents=True)
                (release / "daimon-gateway").write_bytes(b"\0" * 10)
                (release / "release.json").write_text("{}")
                (release / "receipts" / "cut-recovery.json").write_text("{}")
            (root / "unrelated").mkdir()
            dd.set_link(root, "current", root / "gateway-2026.12.06.4")
            dd.set_link(root, "previous", root / "gateway-2026.12.06.2")
            plan = dd.gc(root, apply=False)
            self.assertEqual(plan["would_remove"], ["gateway-2026.12.06.1", "gateway-2026.12.06.3"])
            dd.gc(root, apply=True)
            self.assertEqual(sorted(p.name for p in dd.release_dirs(root)),
                             ["gateway-2026.12.06.2", "gateway-2026.12.06.4"])
            self.assertTrue((root / "unrelated").is_dir())
            archive = root / "retired" / "gateway-2026.12.06.1-evidence.tar.gz"
            import tarfile
            with tarfile.open(archive) as tar:
                names = tar.getnames()
            self.assertIn("gateway-2026.12.06.1/receipts/cut-recovery.json", names)
            self.assertNotIn("gateway-2026.12.06.1/daimon-gateway", names)

    def test_set_link_is_atomic_replace(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            (root / "a").mkdir()
            (root / "b").mkdir()
            dd.set_link(root, "current", root / "a")
            dd.set_link(root, "current", root / "b")
            self.assertEqual(dd.link_target(root, "current"), (root / "b").resolve())


class Locking(unittest.TestCase):
    def test_second_holder_is_refused_with_the_operator_record(self):
        with tempfile.TemporaryDirectory() as root:
            with dd.component_lock(root, "gateway", "deploy x") as record:
                self.assertEqual(record["action"], "deploy x")
                with self.assertRaises(dd.Refused) as refused:
                    with dd.component_lock(root, "gateway", "deploy y"):
                        pass
                self.assertEqual(refused.exception.code, dd.EXIT_LOCKED)
                self.assertIn("deploy x", str(refused.exception))
            with dd.component_lock(root, "gateway", "deploy z"):
                pass

    def test_legacy_lock_is_honoured(self):
        with tempfile.TemporaryDirectory() as root:
            legacy = Path(root) / "legacy.lock"
            import fcntl
            with open(legacy, "a") as held:
                fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
                with self.assertRaises(dd.Refused):
                    with dd.component_lock(Path(root) / "rel", "gateway", "deploy", [legacy]):
                        pass


class DropIns(unittest.TestCase):
    def test_only_overridden_execstart_dropins_retire(self):
        files = {
            "activity-observer.conf": "[Unit]\nWants=x.service\n",
            "zz-env.conf": "[Service]\nEnvironment=\"A=1\"\n",
            "zzzz-old.conf": "[Service]\nExecStart=\nExecStart=/old/bin /old/p\n",
            "zzzzz-older.conf": "[Service]\nExecStart=\nExecStart=/older/bin /older/p\n",
            "zzzzzz-old.rollback": "[Service]\nExecStart=\nExecStart=/rb/bin /rb/p\n",
            "zzzzzzz-selector.conf": "[Service]\nEnvironmentFile=/e\nExecStart=\nExecStart=/new/bin /new/p\n",
            "zzzzzzzz-socket.conf": "[Unit]\nWants=s.socket\n[Service]\nSockets=s.socket\n",
        }
        retire, last = dd.tidy_plan(files)
        self.assertEqual(last, "zzzzzzz-selector.conf")
        self.assertEqual(retire, ["zzzz-old.conf", "zzzzz-older.conf", "zzzzzz-old.rollback"])

    def test_owned_teledaimon_dropin_sorts_last(self):
        name = "zzzzzzzzzzzzzzzz-daimon-deploy.conf"
        self.assertEqual(sorted([name, "zzzzzzzzzzzzz-gateway-master-8ef6e7e0.conf",
                                 "zzzzzzzzzzzz-portability-char-design.conf"])[-1], name)


class Drift(unittest.TestCase):
    def test_hot_applied_file_shows_as_drift(self):
        with tempfile.TemporaryDirectory() as root:
            release = Path(root)
            (release / "adapters" / "claude").mkdir(parents=True)
            worker = release / "adapters" / "claude" / "console-worker.py"
            worker.write_text("print(1)\n")
            tracked = {"adapters/claude/console-worker.py": dd.git_blob_sha(worker),
                       "adapters/claude/gone.py": "0" * 40}
            self.assertEqual(dd.tree_drift(release, tracked)["changed"], [])
            worker.write_text("print(2)\n")
            (release / "adapters" / "claude" / "console-worker.py.rollback-x").write_text("print(1)\n")
            drift = dd.tree_drift(release, tracked)
            self.assertEqual(drift["changed"], ["adapters/claude/console-worker.py"])
            self.assertEqual(drift["added"], ["adapters/claude/console-worker.py.rollback-x"])
            self.assertEqual(drift["missing"], ["adapters/claude/gone.py"])

    def test_blob_sha_matches_git(self):
        with tempfile.NamedTemporaryFile() as handle:
            handle.write(b"hello\n")
            handle.flush()
            self.assertEqual(dd.git_blob_sha(handle.name), "ce013625030ba8dba906f756967f9e9ca394464a")


class Space(unittest.TestCase):
    def test_floor_is_the_smaller_of_percent_and_absolute(self):
        ok, free, floor = dd.free_enough("/", percent=0.0, absolute=1)
        self.assertTrue(ok)
        self.assertEqual(floor, 0.0)


if __name__ == "__main__":
    unittest.main()
