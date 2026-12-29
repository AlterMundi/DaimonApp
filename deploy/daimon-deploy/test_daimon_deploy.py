"""Unit tests for daimon-deploy (standard library only)."""
import contextlib
import datetime
import fcntl
import io
import itertools
import json
import pwd
import os
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import types
import unittest
import uuid
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import core_release  # noqa: E402
import daimon_deploy as dd  # noqa: E402
import fleet  # noqa: E402
import fleet_body  # noqa: E402


OLD, NEW = "gateway-2026.12.10.1", "gateway-2026.12.13.4"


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
            # After a way back the commands are still those of the newest one: without it there would be no way forward.
            dd.set_link(root, "current", root / "gateway-2026.12.06.2")
            self.assertEqual(dd.gc(root, apply=False)["would_remove"], [])

    def test_console_adapters_follow_the_serving_release_and_keep_theirs_until_then(self):
        # Eko 2026-12-13: consoles 73 and 105 had no Gateway turn since
        # 12.09.6 and kept its hooks while 12.10.17 served.
        with tempfile.TemporaryDirectory() as tmp:
            root, consoles = Path(tmp) / "releases", Path(tmp) / "consoles"
            for n in range(1, 5):
                (root / f"gateway-2026.12.06.{n}" / "adapters" / "claude").mkdir(parents=True)
                (root / f"gateway-2026.12.06.{n}" / "daimon-gateway").write_bytes(b"\0")
            (Path(tmp) / "elsewhere").mkdir()
            links = {"73": root / "gateway-2026.12.06.1/adapters/claude",
                     "105": root / "gateway-2026.12.06.3/adapters/claude",
                     "14": root / "gateway-2026.12.06.4/adapters/claude",
                     "9": Path(tmp) / "elsewhere"}
            for topic, target in links.items():
                (consoles / topic).mkdir(parents=True)
                os.symlink(target, consoles / topic / "adapter")
            dd.set_link(root, "current", root / "gateway-2026.12.06.4")
            dd.set_link(root, "previous", root / "gateway-2026.12.06.2")
            # Until repointed, a release a console still runs is kept.
            self.assertEqual(dd.gc(root, apply=False, consoles=consoles)["would_remove"], [])
            moved = dd.repoint_console_adapters(consoles, root, root / "gateway-2026.12.06.4")
            self.assertEqual(sorted(m["console"] for m in moved), ["105", "73"])
            for topic in ("73", "105", "14"):
                self.assertEqual(os.readlink(consoles / topic / "adapter"),
                                 str(root / "gateway-2026.12.06.4/adapters/claude"))
            self.assertEqual(os.readlink(consoles / "9" / "adapter"), str(Path(tmp) / "elsewhere"))
            self.assertEqual(dd.gc(root, apply=False, consoles=consoles)["would_remove"],
                             ["gateway-2026.12.06.1", "gateway-2026.12.06.3"])
            # A release without the adapter tree moves nothing.
            self.assertEqual(dd.repoint_console_adapters(consoles, root, root / "missing"), [])

    def test_set_link_is_atomic_replace(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            (root / "a").mkdir()
            (root / "b").mkdir()
            dd.set_link(root, "current", root / "a")
            dd.set_link(root, "current", root / "b")
            self.assertEqual(dd.link_target(root, "current"), (root / "b").resolve())


def _fake_process(proc, pid, exe=None, cwd=None, argv=(), environ=(), maps="", fds=()):
    entry = Path(proc) / str(pid)
    (entry / "fd").mkdir(parents=True)
    if exe:
        os.symlink(exe, entry / "exe")
    if cwd:
        os.symlink(cwd, entry / "cwd")
    (entry / "cmdline").write_bytes(b"".join(a.encode() + b"\0" for a in argv))
    (entry / "environ").write_bytes(b"".join(e.encode() + b"\0" for e in environ))
    (entry / "maps").write_text(maps)
    for number, target in enumerate(fds):
        os.symlink(target, entry / "fd" / str(number))
    return entry


class ReferencedPaths(unittest.TestCase):
    """Retirement keeps any release a running process or loaded unit still names."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.root = base / "releases"
        self.proc = base / "proc"
        self.etc = base / "etc"
        for directory in (self.proc, self.etc):
            directory.mkdir()
        for n in range(1, 8):
            (self.root / f"gateway-2026.12.06.{n}" / "adapters").mkdir(parents=True)
        self.rel = lambda n: self.root / f"gateway-2026.12.06.{n}"

    def tearDown(self):
        self.tmp.cleanup()

    def refs(self, units=""):
        return dd.referenced_paths(self.root, proc=self.proc, unit_properties=lambda: units)

    def test_exe_cwd_and_argv(self):
        _fake_process(self.proc, 10, exe=str(self.rel(1) / "daimon-gateway"), cwd=str(self.rel(2)),
                      argv=["/usr/bin/python3", str(self.rel(3) / "adapters" / "x.py")])
        self.assertEqual(self.refs(), {"gateway-2026.12.06.1", "gateway-2026.12.06.2", "gateway-2026.12.06.3"})

    def test_environment_values(self):
        _fake_process(self.proc, 11, argv=["/bin/true"],
                      environ=["HOME=/home/x", f"PYTHONPATH=/opt/a:{self.rel(4)}/adapters"])
        self.assertEqual(self.refs(), {"gateway-2026.12.06.4"})

    def test_memory_maps_and_open_fds(self):
        maps = (f"7f00-7f01 r-xp 00000000 08:01 1 {self.rel(5)}/adapters/lib.so\n"
                "7f02-7f03 r--p 00000000 08:01 2 /usr/lib/libc.so.6\n")
        _fake_process(self.proc, 12, argv=["/bin/sleep"], maps=maps,
                      fds=["/dev/null", f"{self.rel(6)}/adapters/state.db", "socket:[123]"])
        self.assertEqual(self.refs(), {"gateway-2026.12.06.5", "gateway-2026.12.06.6"})

    def test_provider_source_in_a_config_named_by_argv(self):
        """The native-bridge case: the release is named only inside its JSON config."""
        config = self.etc / "bridge.json"
        config.write_text(json.dumps({"provider_source": str(self.rel(1) / "adapters" / "provider"),
                                      "port": 8080}))
        toml = self.etc / "other.toml"
        toml.write_text(f'source = "{self.rel(2)}/adapters"\n')
        relative = self.etc / "rel.json"
        relative.write_text(json.dumps({"path": str(self.rel(3))}))
        _fake_process(self.proc, 13, cwd=str(self.etc),
                      argv=["/usr/bin/node", "bridge.js", "--config", str(config),
                            f"--other={toml}", "rel.json"])
        self.assertEqual(self.refs(), {"gateway-2026.12.06.1", "gateway-2026.12.06.2", "gateway-2026.12.06.3"})

    def test_config_named_by_environment_value(self):
        config = self.etc / "env.json"
        config.write_text(json.dumps({"provider_source": str(self.rel(7))}))
        _fake_process(self.proc, 14, argv=["/bin/true"], environ=[f"BRIDGE_CONFIG={config}"])
        self.assertEqual(self.refs(), {"gateway-2026.12.06.7"})

    def test_named_files_are_bounded(self):
        big = self.etc / "big.json"
        big.write_bytes(b" " * (dd.SCAN_FILE_MAX + 1) + str(self.rel(1)).encode())
        _fake_process(self.proc, 15, argv=["/bin/x", str(big), str(self.etc)])
        self.assertEqual(self.refs(), set())

    def test_exhausted_file_budget_keeps_every_release(self):
        configs = []
        for n in range(3):
            config = self.etc / f"c{n}.json"
            config.write_text("{}")
            configs.append(str(config))
        _fake_process(self.proc, 16, argv=["/bin/x", *configs])
        old = dd.SCAN_FILES_BUDGET
        dd.SCAN_FILES_BUDGET = 2
        try:
            self.assertEqual(self.refs(), {p.name for p in dd.release_dirs(self.root)})
        finally:
            dd.SCAN_FILES_BUDGET = old

    def test_current_alias_resolves_to_its_release(self):
        dd.set_link(self.root, "current", self.rel(4))
        _fake_process(self.proc, 17, argv=[str(self.root / "current" / "daimon-gateway")])
        self.assertIn("gateway-2026.12.06.4", self.refs())

    def test_loaded_units_their_files_and_the_files_they_name(self):
        units = self.etc / "systemd"
        (units / "a.service.d").mkdir(parents=True)
        fragment = units / "a.service"
        fragment.write_text("[Service]\nExecStart=/usr/bin/node /srv/app/bridge.js\n")
        envfile = self.etc / "a.env"
        envfile.write_text(f"PROVIDER={self.rel(3)}/adapters\n")
        config = self.etc / "unit-config.json"
        config.write_text(json.dumps({"provider_source": str(self.rel(4))}))
        dropin = units / "a.service.d" / "override.conf"
        dropin.write_text(f"[Service]\nEnvironmentFile=-{envfile}\n"
                          f"ExecStartPost={self.rel(5)}/adapters/hook --config {config}\n")
        show = "\n".join([
            "Id=a.service",
            f"FragmentPath={fragment}",
            f"DropInPaths={dropin}",
            f"ExecStart={{ path=/usr/bin/node ; argv[]=/usr/bin/node {self.rel(1)}/adapters/b.js ; }}",
            f"WorkingDirectory={self.rel(2)}",
            "Environment=A=1",
            "",
            "Id=b.service",
            "FragmentPath=",
            f"Environment=SRC={self.rel(6)}/adapters",
        ])
        self.assertEqual(self.refs(show), {f"gateway-2026.12.06.{n}" for n in range(1, 7)})

    def test_unreadable_sources_add_nothing(self):
        (self.proc / "99").mkdir()
        (self.proc / "self").mkdir()
        self.assertEqual(self.refs("garbage\nFragmentPath=/nonexistent/unit.service\n"), set())

    def test_gc_does_not_retire_a_release_named_only_in_a_running_config(self):
        config = self.etc / "bridge.json"
        config.write_text(json.dumps({"provider_source": str(self.rel(1) / "adapters" / "provider")}))
        _fake_process(self.proc, 20, argv=["/usr/bin/node", "bridge.js", "--config", str(config)])
        dd.set_link(self.root, "current", self.rel(7))
        dd.set_link(self.root, "previous", self.rel(6))
        original = dd.referenced_paths
        dd.referenced_paths = lambda root: original(root, proc=self.proc, unit_properties=lambda: "")
        try:
            result = dd.gc(self.root, apply=True)
        finally:
            dd.referenced_paths = original
        self.assertIn("gateway-2026.12.06.1", result["kept"])
        self.assertTrue(self.rel(1).is_dir())
        self.assertFalse(self.rel(2).exists())
        self.assertEqual(sorted(p.name for p in dd.release_dirs(self.root)),
                         ["gateway-2026.12.06.1", "gateway-2026.12.06.6", "gateway-2026.12.06.7"])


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

    def test_the_tool_of_a_release_from_before_the_rule_of_the_core_does_not_get_the_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            with open(Path(tmp) / ".deploy.lock", "a") as before:  # one of these goes on
                fcntl.flock(before, fcntl.LOCK_EX)
                with self.assertRaisesRegex(dd.Refused, "is held"), dd.component_lock(tmp, "gateway", "x"):
                    pass
            for _ in range(2):
                with dd.component_lock(tmp, "gateway", "x"):
                    self.assertRaises(IsADirectoryError, open, Path(tmp) / ".deploy.lock", "a")
            self.assertEqual(dd.HELD, [])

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



class Selector(unittest.TestCase):
    """deploy/daimon-deploy/select.py: the rolling selector shipped with each release."""

    @classmethod
    def setUpClass(cls):
        cls.sel = _load_selector()

    def test_selection_names_only_binary_and_profile(self):
        text = self.sel.selection(Path("/r/g-1/daimon-gateway"), Path("/r/g-1/gateway.toml"))
        self.assertEqual(text, b"[Service]\nExecStart=\nExecStart=/r/g-1/daimon-gateway /r/g-1/gateway.toml\n")
        self.assertNotIn(b"EnvironmentFile", text)

    def test_selected_exec_reads_the_last_execstart(self):
        legacy = (b"[Service]\nEnvironmentFile=/old/maintenance.env\nExecStart=\n"
                  b"ExecStart=/r/g-1/daimon-gateway /r/g-1/gateway.toml\n")
        self.assertEqual(self.sel.selected_exec(legacy), (Path("/r/g-1/daimon-gateway"), Path("/r/g-1/gateway.toml")))
        with self.assertRaises(RuntimeError):
            self.sel.selected_exec(b"[Service]\nExecStart=\n")

    def test_replace_is_compare_and_swap(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "selector.conf"
            path.write_bytes(b"old")
            path.chmod(0o640)
            self.sel.replace(path, b"old", b"new")
            self.assertEqual(path.read_bytes(), b"new")
            self.assertEqual(path.stat().st_mode & 0o777, 0o640)
            with self.assertRaises(RuntimeError):
                self.sel.replace(path, b"old", b"other")
            self.assertEqual(path.read_bytes(), b"new")

    def test_profiles_must_share_journal_socket_and_resident_roots(self):
        base = ('db_path = "/s/j.sqlite3"\n[codex]\nshared_app_server = true\n'
                '[session_control]\nsocket_path = "/s/control.sock"\nhuman_id = 1\n'
                '[interaction.qwen_foreground]\nworker_command = ["/n", "@W@"]\n'
                '[interaction.qwen_foreground.resident_worker]\nstate_root = "/s/resident"\n')
        import tomllib
        with tempfile.TemporaryDirectory() as tmp:
            a, b, c = (Path(tmp) / n for n in ("a.toml", "b.toml", "c.toml"))
            a.write_text(base.replace("@W@", "/r/1/w.mjs"))
            b.write_text(base.replace("@W@", "/r/2/w.mjs"))
            c.write_text(base.replace("/s/resident", "/elsewhere"))
            reference = tomllib.loads(a.read_text())
            self.assertEqual(self.sel.receiving_roots(a, reference), self.sel.receiving_roots(b, reference))
            self.assertNotEqual(self.sel.receiving_roots(a, reference), self.sel.receiving_roots(c, reference))
            d = Path(tmp) / "d.toml"
            d.write_text(base.replace("/s/j.sqlite3", "/other.sqlite3"))
            with self.assertRaises(RuntimeError):
                self.sel.receiving_roots(d, reference)

    def test_arguments(self):
        fence = "12345678-1234-1234-1234-123456789abc"
        parsed = self.sel.parse(["--roll", "/b", "/p", "f" * 64, "--fence", fence, "--recover-resident", "7"])
        self.assertEqual((parsed["fence"], parsed["recover"]), (fence, 7))
        self.assertEqual(self.sel.parse(["--resident-readiness"]), {"action": "readiness"})
        for bad in (["--roll", "/b"], ["--roll", "/b", "/p", "s", "--fence", "nope"], ["--apply"]):
            with self.assertRaises((SystemExit, ValueError)):
                self.sel.parse(bad)


def _load_selector():
    import importlib.util
    spec = importlib.util.spec_from_file_location("daimon_deploy_select", Path(__file__).resolve().parent / "select.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class AdmissionPause(unittest.TestCase):
    """The deploy pauses admission through the Gateway's timed rollout fence."""

    def gateway(self, tmp, script):
        binary = Path(tmp) / "daimon-gateway"
        binary.write_text("#!/bin/sh\n" + script)
        binary.chmod(0o700)
        return dd.Gateway({"releases": tmp, "repo": tmp}), binary

    def test_a_binary_without_the_timed_fence_drains_without_a_pause(self):
        with tempfile.TemporaryDirectory() as tmp:
            gateway, binary = self.gateway(tmp, 'echo "Error: invalid UUID" >&2; exit 1\n')
            self.assertIsNone(gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 900))

    def test_an_armed_fence_is_returned_with_a_bounded_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            calls = Path(tmp) / "calls"
            gateway, binary = self.gateway(tmp, (
                f'echo "$@" >> {calls}\n'
                'printf \'{"ok":true,"result":{"rollout":"%s","armed":true,"ready":true}}\' "$5"\n'))
            fence = gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 99999)
            self.assertIsNotNone(fence)
            args = calls.read_text().split()
            self.assertEqual(args[2:6], ["rollout", "begin", fence, str(dd.PAUSE_MAX_SECONDS)])
            gateway.admission_resume(binary, Path(tmp) / "gateway.toml", fence)
            self.assertIn(f"rollout cancel {fence}", calls.read_text())

    # What each release says of a request over the socket's capacity (#1928).
    BUSY = ('echo "Error: Broken pipe (os error 32)" >&2; exit 1',
            'echo "Error: Connection reset by peer (os error 104)" >&2; exit 1',
            'echo "Error: unexpected end of file" >&2; exit 1',
            'echo "Error: Gateway control busy: nothing was done, ask again (Connection reset)" >&2; exit 1')

    def busy_then(self, tmp, busy, times, answer):
        """A Gateway that is busy for the first `times` calls."""
        calls = Path(tmp) / "calls"
        calls.unlink(missing_ok=True)
        gateway, binary = self.gateway(tmp, (
            f'echo "$4 $5" >> {calls}\nif [ $(wc -l < {calls}) -le {times} ]; then {busy}; fi\n{answer}\n'))
        return gateway, binary, calls

    ARMED = 'printf \'{"ok":true,"result":{"rollout":"%s","armed":true,"ready":true}}\' "$5"'

    def test_a_busy_control_socket_is_asked_again(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(dd.Gateway.rollout, "__kwdefaults__",
                                                                     {"sleep": lambda _: None}):
            for busy in self.BUSY:
                gateway, binary, calls = self.busy_then(tmp, busy, 2, self.ARMED)
                fence = gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 600)
                self.assertEqual(calls.read_text().split("\n")[:-1], [f"begin {fence}"] * 3, busy)
                # Always busy: it gives up, bounded, and drains without a pause.
                gateway, binary, calls = self.busy_then(tmp, busy, 99, "exit 1")
                self.assertIsNone(gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 600))
                self.assertEqual(len(calls.read_text().splitlines()), dd.CANARY_CONTROL_ATTEMPTS)
            # A verdict is not asked again.
            gateway, binary, calls = self.busy_then(tmp, 'echo "Error: Another rollout is draining" >&2; exit 1', 9, "")
            self.assertIsNone(gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 600))
            self.assertEqual(len(calls.read_text().splitlines()), 1)

    def test_the_selector_asks_again_too(self):
        sel, fence, quiet = _load_selector(), "12345678-1234-1234-1234-123456789abc", {"sleep": lambda _: None}
        with tempfile.TemporaryDirectory() as tmp:
            for busy in self.BUSY:
                for verb in ("begin", "status", "cancel"):
                    _, binary, calls = self.busy_then(tmp, busy, 2, self.ARMED)
                    self.assertTrue(sel.rollout_control(binary, "p", verb, fence, **quiet)["armed"])
                    self.assertEqual(calls.read_text().splitlines(), [f"{verb} {fence}"] * 3, busy)
                _, binary, calls = self.busy_then(tmp, busy, 99, "")
                with self.assertRaises(RuntimeError):
                    sel.rollout_control(binary, "p", "status", fence, **quiet)
                self.assertEqual(len(calls.read_text().splitlines()), sel.CONTROL_ATTEMPTS)
            # The lost answer of a cancel that was done.
            gone = 'echo \'{"ok":false,"error":"Rollout fence has changed or expired"}\'; exit 1'
            _, binary, _ = self.busy_then(tmp, self.BUSY[0], 1, gone)
            self.assertFalse(sel.rollout_control(binary, "p", "cancel", fence, **quiet)["armed"])
            _, binary, calls = self.busy_then(tmp, self.BUSY[0], 0, gone)
            with self.assertRaisesRegex(RuntimeError, "changed or expired"):
                sel.rollout_control(binary, "p", "cancel", fence, **quiet)
            self.assertEqual(len(calls.read_text().splitlines()), 1)

    def test_a_reply_for_another_operation_is_not_a_pause(self):
        with tempfile.TemporaryDirectory() as tmp:
            gateway, binary = self.gateway(tmp, 'echo \'{"ok":true,"result":{"rollout":"other","armed":true}}\'\n')
            self.assertIsNone(gateway.admission_pause(binary, Path(tmp) / "gateway.toml", 600))

    def test_the_selector_ships_beside_the_tool(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(dd.Gateway({"releases": tmp, "repo": tmp}).selector, dd.HERE / "select.py")
            self.assertTrue((dd.HERE / "select.py").is_file())

    def test_paused_count_reads_deferred_markers(self):
        with tempfile.TemporaryDirectory() as tmp:
            journal = Path(tmp) / "j.sqlite3"
            db = sqlite3.connect(journal)
            with db:
                db.execute("CREATE TABLE bot_state(key TEXT PRIMARY KEY, value TEXT)")
                db.executemany("INSERT INTO bot_state VALUES (?,?)", [
                    ("portable_rollout", "{}"), ("portable_rollout_deferred:a", "f"),
                    ("portable_rollout_deferred:b", "f")])
            db.close()
            self.assertEqual(dd.paused_count(journal), 2)


FAKE_CONTROL = r'''#!@PYTHON@
import json
import pathlib
import sys

state = pathlib.Path(__file__).with_name("state.json")
data = json.loads(state.read_text()) if state.exists() else {}
mode = pathlib.Path(__file__).with_name("mode").read_text().strip()
args = sys.argv[3:]
result = None
if args[:2] in (["presentation", "list"], ["presentation", "before"]):
    items = []
    if data.get("nonce") and mode in ("visible", "published", "slow", "old", "busy", "settling") and args[1] == "before":
        data["polls"] = data.get("polls", 0) + 1
        if mode != "slow" or data["polls"] > 3:
            items.append({"kind": "worker_result", "preview": "Canary reply " + data["nonce"]})
    if data.get("nonce") and mode in ("new_core", "new_core_silent"):
        # The person's own original is an item too: never a reply.
        items.append({"kind": "conversation", "preview": "#Canary " + data["nonce"]})
        if mode == "new_core":
            items.append({"kind": "integrator_answer", "preview": "Canary reply " + data["nonce"]})
    result = {"binding": "b" * 64, "items": items}
elif args[:2] == ["input", "submit"]:
    body = json.loads(args[2])
    if mode == "busy" and data.get("refused", 0) < 2:
        # The owner socket dropped this connection unread (capacity).
        data["refused"] = data.get("refused", 0) + 1
        state.write_text(json.dumps(data))
        print("Error: Broken pipe (os error 32)", file=sys.stderr)
        sys.exit(1)
    if mode == "old" and "client" in body:
        # A release without the deploy-canary surface refuses the field before capture.
        print(json.dumps({"error": "unknown variant `deploy-canary`, expected one of `telegram`", "ok": False}))
        print("Error: Receiving control did not confirm success", file=sys.stderr)
        sys.exit(1)
    if mode == "settling" and data.get("refused", 0) < 2:
        # Right after a selection: the binding or admission is still settling.
        data["refused"] = data.get("refused", 0) + 1
        state.write_text(json.dumps(data))
        print(json.dumps({"error": "Original conversation input binding or admission generation retired",
                          "ok": False}))
        print("Error: Receiving control did not confirm success", file=sys.stderr)
        sys.exit(1)
    data["client"] = body.get("client")
    data["nonce"] = body["text"].split()[1]
    assert body["text"].startswith("#Canary ")
    routing = None if mode == "unrouted" else {"instruction": "i-1", "label": "Canary", "phase": "queued"}
    result = {"id": body["id"], "phase": "routed" if routing else "retained_unsent", "routing": routing}
elif args[:2] == ["input", "delivery"]:
    result = {"incorporation": {"state": "cancelled" if mode.startswith("new_core") else "verified"}, "next_action": "publish_pending_reply",
              "publication": {"state": "published" if mode == "published" else "pending"}}
state.write_text(json.dumps(data))
print(json.dumps({"ok": True, "result": result}))
'''


class Canary(unittest.TestCase):
    """daimon-deploy verifies one original and its visible reply after a selection."""

    def fake(self, tmp, mode):
        binary = Path(tmp) / "daimon-gateway"
        binary.write_text(FAKE_CONTROL.replace("@PYTHON@", sys.executable))
        binary.chmod(0o700)
        (Path(tmp) / "mode").write_text(mode)
        return binary, Path(tmp) / "gateway.toml"

    @staticmethod
    def clock():
        now = [0.0]
        return (lambda: now[0]), (lambda seconds: now.__setitem__(0, now[0] + seconds))

    def test_without_a_target_the_receipt_says_not_configured_never_success(self):
        for cfg in (None, {}, {"timeout_seconds": 5}):
            result = dd.canary("/nonexistent/daimon-gateway", "/nonexistent/gateway.toml", cfg)
            self.assertEqual(result["state"], "not_configured")
            self.assertIsNone(dd.canary_reason({**result, "phase": "after_selection"}))

    def test_one_original_with_its_visible_reply_is_verified(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "visible")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)
            self.assertTrue(result["reply_visible"])
            self.assertEqual((result["incorporation"], result["instruction"]), ("verified", "i-1"))
            self.assertTrue(result["nonce"].startswith("canary-"))

    def test_a_target_of_the_new_core_is_verified_by_its_entrys_answer(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "new_core")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual((result["state"], result["served_by"]), ("verified", "new_core"), result)
        for mode, more in (("new_core_silent", {}), ("new_core", {"require_publication": True})):
            with tempfile.TemporaryDirectory() as tmp:
                binary, profile = self.fake(tmp, mode)
                clock, sleep = self.clock()
                result = dd.canary(binary, profile, {"target": "Canary", "timeout_seconds": 6, **more},
                                   clock=clock, sleep=sleep)
                self.assertEqual(result["state"], "failed", result)

    def test_the_original_is_marked_as_the_deploy_canary_and_an_older_release_still_verifies(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "visible")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)
            state = json.loads((Path(tmp) / "state.json").read_text())
            self.assertEqual(state["client"], {"surface": "deploy-canary"})
            self.assertNotIn("client_surface", result)
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "old")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)
            self.assertEqual(result["client_surface"], "unsupported")
            self.assertIsNone(json.loads((Path(tmp) / "state.json").read_text())["client"])

    def test_a_dropped_owner_connection_is_retried_not_a_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "busy")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)
            self.assertEqual(result["control_retries"], 2)
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "daimon-gateway"
            binary.write_text("#!/bin/sh\necho 'Error: Broken pipe (os error 32)' >&2\nexit 1\n")
            binary.chmod(0o700)
            clock, sleep = self.clock()
            result = dd.canary(binary, Path(tmp) / "g.toml", {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "failed")
            self.assertIn("Broken pipe", result["reason"])
            self.assertEqual(result["control_retries"], dd.CANARY_CONTROL_ATTEMPTS - 1)

    def test_a_refused_submit_is_retried_with_a_fresh_binding_and_its_reason_kept(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "settling")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary"}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)
            self.assertEqual(result["submit_refusals"], 2)
            self.assertIn("admission generation retired", result["last_refusal"])
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "daimon-gateway"
            binary.write_text("#!/bin/sh\nif [ \"$4\" = submit ]; then echo '{\"ok\": false, \"error\": \"Conversation unavailable\"}'; "
                              "echo 'Error: Receiving control did not confirm success' >&2; exit 1; fi\n"
                              "echo '{\"ok\": true, \"result\": {\"binding\": \"b\"}}'\n")
            binary.chmod(0o700)
            clock, sleep = self.clock()
            result = dd.canary(binary, Path(tmp) / "g.toml", {"target": "Canary", "timeout_seconds": 10},
                               clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "failed")
            self.assertIn("Conversation unavailable", result["reason"])
            self.assertLessEqual(clock(), 12)

    def test_a_late_reply_is_waited_for_within_the_bound(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "slow")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary", "timeout_seconds": 30}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "verified", result)

    def test_no_visible_reply_fails_within_the_timeout(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "silent")
            clock, sleep = self.clock()
            result = dd.canary(binary, profile, {"target": "Canary", "timeout_seconds": 10}, clock=clock, sleep=sleep)
            self.assertEqual(result["state"], "failed")
            self.assertFalse(result["reply_visible"])
            self.assertIn("visible reply", result["reason"])
            self.assertLessEqual(clock(), 12)

    def test_publication_can_be_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            clock, sleep = self.clock()
            binary, profile = self.fake(tmp, "visible")
            strict = {"target": "Canary", "timeout_seconds": 6, "require_publication": True}
            self.assertEqual(dd.canary(binary, profile, strict, clock=clock, sleep=sleep)["state"], "failed")
            (Path(tmp) / "mode").write_text("published")
            self.assertEqual(dd.canary(binary, profile, strict, clock=clock, sleep=sleep)["state"], "verified")

    def test_an_original_not_routed_to_the_target_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, profile = self.fake(tmp, "unrouted")
            result = dd.canary(binary, profile, {"target": "Canary"})
            self.assertEqual(result["state"], "failed")
            self.assertIn("not routed", result["reason"])

    def test_a_refused_owner_control_fails_and_an_invalid_target_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "daimon-gateway"
            binary.write_text("#!/bin/sh\necho 'Error: socket' >&2\nexit 1\n")
            binary.chmod(0o700)
            self.assertEqual(dd.canary(binary, Path(tmp) / "g.toml", {"target": "Canary"})["state"], "failed")
            self.assertEqual(dd.canary(binary, Path(tmp) / "g.toml", {"target": "#all; rm"})["state"], "failed")

    def test_a_failed_canary_is_a_rollback_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, _ = self.fake(tmp, "silent")
            release = Path(tmp)
            gateway = dd.Gateway({"releases": tmp, "repo": tmp, "canary": {"target": "Canary", "timeout_seconds": 0}})
            watched = []
            original_watch = dd.watch
            dd.watch = lambda *a, **k: watched.append(a) or None
            try:
                reason, state = gateway.verify_serving(release, release / "receipts", {}, 0)
            finally:
                dd.watch = original_watch
            self.assertTrue(reason.startswith("canary after_selection"), reason)
            self.assertEqual(state, "failed")
            self.assertEqual(watched, [], "a failed canary rolls back before the watch")
            receipt = json.loads((release / "receipts" / "canary-after_selection.json").read_text())
            self.assertEqual((receipt["state"], receipt["phase"]), ("failed", "after_selection"))

    def test_the_end_of_watch_canary_also_decides(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, _ = self.fake(tmp, "visible")
            release = Path(tmp)
            gateway = dd.Gateway({"releases": tmp, "repo": tmp, "canary": {"target": "Canary", "timeout_seconds": 0}})
            original_watch = dd.watch

            def watch(*_args, **_kwargs):
                (Path(tmp) / "mode").write_text("silent")  # the reply stops arriving during the watch
                return None
            dd.watch = watch
            try:
                reason, state = gateway.verify_serving(release, release / "receipts", {}, 0)
            finally:
                dd.watch = original_watch
            self.assertTrue(reason.startswith("canary end_of_watch"), reason)
            self.assertEqual(json.loads((release / "receipts" / "canary-after_selection.json").read_text())["state"],
                             "verified")

    def test_not_configured_is_recorded_and_does_not_replace_the_watch(self):
        with tempfile.TemporaryDirectory() as tmp:
            release = Path(tmp)
            gateway = dd.Gateway({"releases": tmp, "repo": tmp})
            original_watch = dd.watch
            dd.watch = lambda *a, **k: "owner control refused"
            try:
                reason, state = gateway.verify_serving(release, release / "receipts", {}, 0)
            finally:
                dd.watch = original_watch
            self.assertEqual((reason, state), ("owner control refused", "not_configured"))
            self.assertEqual(json.loads((release / "receipts" / "canary-after_selection.json").read_text())["state"],
                             "not_configured")

    def test_the_canary_worker_echoes_the_nonce_without_a_model(self):
        import subprocess
        worker = dd.HERE / "canary_worker.py"
        packet = {"schema": "s", "inputId": "i", "sessionId": "n", "text": "#Canary canary-" + "a" * 32,
                  "workspace": "/w"}
        process = subprocess.Popen([sys.executable, "-B", str(worker)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
        process.stdin.write(json.dumps(packet) + "\n")
        process.stdin.flush()
        prepared = json.loads(process.stdout.readline())
        self.assertEqual((prepared["type"], prepared["nativeSessionId"], prepared["workspace"]),
                         ("prepare_submission", "n", "/w"))
        process.stdin.write(json.dumps({"committed": True, "observeAcceptance": True}) + "\n")
        process.stdin.flush()
        self.assertEqual(json.loads(process.stdout.readline())["type"], "input_accepted")
        outcome = json.loads(process.stdout.readline())["outcome"]
        self.assertEqual((outcome["phase"], outcome["text"]), ("completed", "Canary reply canary-" + "a" * 32))
        self.assertEqual(process.wait(timeout=10), 0)
        process.stdin.close()
        process.stdout.close()

    def test_the_canary_worker_explains_itself_to_a_person_in_their_language(self):
        import importlib.util
        import subprocess
        spec = importlib.util.spec_from_file_location("canary_worker", dd.HERE / "canary_worker.py")
        canary = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(canary)
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / "gateway.toml"
            profile.write_text('[telegram]\nhuman_request_language = "es"\n')
            self.assertEqual(canary.human_language(profile), "es")
            profile.write_text('[telegram]\nhuman_request_language = "xx"\n')
            self.assertEqual(canary.human_language(profile), "en")
            self.assertEqual(canary.human_language(Path(directory) / "missing.toml"), "en")
        self.assertIn("topic de prueba", canary.EXPLANATION["es"])
        worker = dd.HERE / "canary_worker.py"
        packet = {"schema": "s", "inputId": "i", "sessionId": "n", "text": "PARÁ!"}
        process = subprocess.Popen([sys.executable, "-B", str(worker)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
        process.stdin.write(json.dumps(packet) + "\n")
        process.stdin.flush()
        process.stdout.readline()
        process.stdin.write(json.dumps({"committed": True}) + "\n")
        process.stdin.flush()
        outcome = json.loads(process.stdout.readline())["outcome"]
        self.assertEqual(outcome["phase"], "completed")
        self.assertIn(outcome["text"], canary.EXPLANATION.values())
        self.assertNotIn("canary-", outcome["text"])
        self.assertEqual(process.wait(timeout=10), 0)
        process.stdin.close()
        process.stdout.close()

    def test_the_canary_worker_closes_a_declined_submission_with_an_outcome(self):
        import subprocess
        worker = dd.HERE / "canary_worker.py"
        packet = {"schema": "s", "inputId": "i", "sessionId": "n", "text": "#Canary canary-" + "a" * 32}
        process = subprocess.Popen([sys.executable, "-B", str(worker)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
        process.stdin.write(json.dumps(packet) + "\n")
        process.stdin.flush()
        self.assertEqual(json.loads(process.stdout.readline())["type"], "prepare_submission")
        process.stdin.write(json.dumps({"committed": False}) + "\n")
        process.stdin.flush()
        frame = json.loads(process.stdout.readline())
        self.assertEqual((frame["schema"], frame["inputId"], frame["sessionId"], frame["type"]),
                         ("s", "i", "n", "outcome"))
        self.assertEqual(frame["outcome"]["phase"], "not_submitted")
        self.assertEqual(process.stdout.read(), "")
        self.assertEqual(process.wait(timeout=10), 0)
        process.stdin.close()
        process.stdout.close()


# ---------------------------------------------------------------- fleet propagation


def _release(root, tag, canary="verified"):
    releases = Path(root) / "releases"
    release = releases / tag
    for tree in ("adapters/claude", "dashboard", "deploy/daimon-deploy", "scripts/__pycache__"):
        (release / tree).mkdir(parents=True, exist_ok=True)
    (release / "adapters/claude/console-worker.py").write_text("print(1)\n")
    (release / "dashboard/app.py").write_text("app\n")
    (release / "scripts/fleet_body_check.py").write_text("check\n")
    (release / "scripts/__pycache__/x.cpython-313.pyc").write_bytes(b"\0")
    (release / "adapters/claude/console-worker.py.before-hotfix").write_text("old\n")
    (release / "daimon-gateway").write_bytes(b"\x7fELF binary")
    (release / "daimon-gateway").chmod(0o700)
    (release / "teledaimon").symlink_to("daimon-gateway")
    (release / "gateway.toml").write_text("secret = 'host profile'\n")
    (release / "receipts").mkdir()
    (release / "release.json").write_text(json.dumps({"tag": tag, "commit": "c" * 40, "sha256": "s",
                                                      "outside_release_copies": ["/home/x"]}))
    (release / "source-head").write_text("c" * 40 + "\n")
    (release / "holds").write_text("cccccccc\naaaaaaaa\n")
    current = releases / "current"
    if current.is_symlink():
        current.unlink()
    current.symlink_to(tag)
    with open(releases / "history.jsonl", "a") as stream:
        stream.write(json.dumps({"tag": tag, "outcome": "serving", "canary": canary,
                                 "at": "2026-12-13T05:00:00Z"}) + "\n")
    return releases


class Bodies:
    """A stand-in for the route to bodies: what each serves, what it was asked, and how it answers."""

    def __init__(self, serving):
        self.now = {name: {"tag": tag, "staged": [tag]} for name, tag in serving.items()}
        self.gone, self.lost, self.asked, self.answer = set(), False, [], (0, {"outcome": "serving"})

    def __call__(self, body, argv, stdin=None, timeout=None):
        name, act = body["name"], argv[3] if argv[0] == "python3" else argv[0]
        if name in self.gone:
            return 255, "", "ssh: connect to host: Connection timed out"
        if act == "status":
            return 0, json.dumps(self.now[name]) + "\n", ""
        self.asked.append((name, act, *argv[5:]) if act in ("serve", "core") else (name, act))
        if act == "dd":
            self.sent = stdin
        if act == "serve":
            self.now[name]["tag"] = argv[5]
        if act in ("install", "serve", "back", "core"):
            return (255, "", "connection lost") if self.lost else (self.answer[0], json.dumps(self.answer[1]) + "\n", "")
        return 0, "", ""


def _fleet(tmp, route, published, clock=None, **cfg):
    section = {"bodies": [{"name": n} for n in route.now], "state_dir": str(Path(tmp) / "state"), **cfg}
    return fleet.Fleet(section, Path(tmp) / "releases", route=route, publish=published.append, clock=clock or (lambda: 2_000_000_000))


class FleetRoutes(unittest.TestCase):
    def test_local_route_prefixes_the_command(self):
        body = {"name": "oliva", "command": ["sudo", "-n", "incus", "exec", "dm-oliva", "--"]}
        self.assertEqual(fleet.route_argv(body, ["python3", "-I", "-", "status", "{}"]),
                         ["sudo", "-n", "incus", "exec", "dm-oliva", "--", "python3", "-I", "-", "status", "{}"])

    def test_ssh_route_quotes_the_remote_command(self):
        body = {"name": "pixin", "ssh": ["-o", "BatchMode=yes", "debian@host"],
                "command": ["sudo", "-n", "incus", "exec", "dm-pixin", "--"]}
        argv = fleet.route_argv(body, ["python3", "-I", "-", "status", '{"a": "b c"}'])
        self.assertEqual(argv[:4], ["ssh", "-o", "BatchMode=yes", "debian@host"])
        self.assertEqual(argv[4], "sudo -n incus exec dm-pixin -- python3 -I - status '{\"a\": \"b c\"}'")

    def test_body_spec_drops_the_route(self):
        spec = fleet.body_spec({"name": "eko", "ssh": ["root@x"], "command": [], "gateway_unit": "g"}, "gateway-2026.12.13.4")
        self.assertEqual(spec, {"name": "eko", "gateway_unit": "g", "tag": "gateway-2026.12.13.4"})


class FleetPackage(unittest.TestCase):
    def test_package_carries_public_trees_and_never_the_host_profile(self):
        with tempfile.TemporaryDirectory() as tmp:
            releases = _release(tmp, "gateway-2026.12.13.4")
            meta = fleet.package(releases / "gateway-2026.12.13.4", Path(tmp) / "pkg")
            self.assertEqual(meta["tag"], "gateway-2026.12.13.4")
            with tarfile.open(Path(tmp) / "pkg" / "rel.tgz") as archive:
                names = set(archive.getnames())
                self.assertTrue({"daimon-gateway", "teledaimon", "release.json", "source-head", "holds",
                                 "adapters/claude/console-worker.py", "scripts/fleet_body_check.py"} <= names)
                self.assertFalse({"gateway.toml", "receipts"} & names)
                self.assertFalse(any("__pycache__" in n or ".before" in n for n in names))
                self.assertTrue(all(m.uid == 0 and m.uname == "root" for m in archive.getmembers()))
                info = json.loads(archive.extractfile("release.json").read())
                self.assertNotIn("outside_release_copies", info)
            with tarfile.open(Path(tmp) / "pkg" / "conv.tgz") as archive:
                self.assertIn("dashboard/app.py", archive.getnames())
                self.assertNotIn("daimon-gateway", archive.getnames())
            manifest = (Path(tmp) / "pkg" / "rel.manifest").read_text()
            self.assertIn("./daimon-gateway", manifest)
            # the body-side check accepts the extracted package and refuses a changed file
            out = Path(tmp) / "x"
            out.mkdir()
            with tarfile.open(Path(tmp) / "pkg" / "rel.tgz") as archive:
                archive.extractall(out, filter="data")
            fleet_body.verify_manifest(out, Path(tmp) / "pkg" / "rel.manifest")
            (out / "dashboard/app.py").write_text("changed\n")
            with self.assertRaises(fleet_body.Failed):
                fleet_body.verify_manifest(out, Path(tmp) / "pkg" / "rel.manifest")


class FleetWatch(unittest.TestCase):
    """What the timer does: it looks, and alerts while a body is behind."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        _release(self.tmp, NEW)
        self.published = []

    def check(self, bodies, **cfg):
        if entries := cfg.pop("entries", None):
            cfg["bodies"] = entries
        out = _fleet(self.tmp, bodies, self.published, **cfg).check()
        self.assertEqual(bodies.asked, [])  # no body is asked for anything
        return {n: b["outcome"] for n, b in out["bodies"].items()}, out["alerts"]["open"]

    def test_a_body_that_is_behind_is_alerted_until_it_is_updated(self):
        bodies = Bodies({"eko": OLD, "oliva": NEW})
        self.assertEqual(self.check(bodies), ({"eko": "behind", "oliva": "current"}, ["eko"]))
        self.check(bodies)
        self.assertEqual([(p["severity"], p["revision"]) for p in self.published], [("warning", 1)])  # unchanged: no new revision
        self.assertIn("gateway deploy --tag TAG --body NAME", " ".join(self.published[0]["action"].split()))
        bodies.now["eko"]["tag"] = NEW
        self.assertEqual(self.check(bodies)[1], [])
        self.assertEqual((self.published[-1]["processing_state"], self.published[-1]["revision"]), ("resolved", 2))

    def test_the_core_of_a_body_that_takes_it_counts_too(self):
        bodies = Bodies({"eko": NEW})
        how = {"entries": [{"name": "eko", "core_releases": "/r", "automatic": True}]}
        for core, is_in in ((None, "behind"), ("core-aaaaaaaa", "behind"), ("core-cccccccc", "current")):
            bodies.now["eko"]["core"] = {"serving": core}
            self.assertEqual(self.check(bodies, **how)[0], {"eko": is_in})

    def test_what_was_cut_or_is_down_has_no_time_of_grace(self):
        served = fleet._parse_iso("2026-12-13T05:00:00Z")
        for now, is_in, severity in (({"tag": OLD, "next": NEW}, "cut", "error"), ({"tag": None}, "down", "critical"),
                                     ({"tag": OLD, "next": NEW, "changing": True}, "changing", None), ({"tag": OLD}, "behind", None)):
            bodies, self.published = Bodies({is_in: OLD}), []
            bodies.now[is_in] = now
            self.assertEqual(self.check(bodies, clock=lambda: served + 60)[0], {is_in: is_in})
            self.assertEqual([p["severity"] for p in self.published], [severity] if severity else [])

    def test_one_that_does_not_answer_is_one_incident_until_it_does(self):
        served = fleet._parse_iso("2026-12-13T05:00:00Z")
        bodies, now = Bodies({"eko": OLD}), [served + 60]
        bodies.gone = {"eko"}
        self.check(bodies, clock=lambda: now[0])
        self.assertEqual([p["problem_code"] for p in self.published], ["observation_unreadable"])
        bodies.gone, now[0] = set(), served + 31 * 60
        self.check(bodies, clock=lambda: now[0])
        self.assertEqual(self.published[-1]["problem_code"], "observation_stale")
        bodies.now["eko"]["tag"] = NEW
        self.check(bodies, clock=lambda: now[0])
        self.assertEqual((self.published[-1]["processing_state"], len({p["incident_id"] for p in self.published})), ("resolved", 1))

    def test_drift_raises_a_warning_and_closes_when_cleared(self):
        bodies = Bodies({"oliva": NEW})
        bodies.now["oliva"]["drift"] = {"release_owned_copies": {"/home/agent/x/matrix_operator.py": ["~/.config/g.toml"]},
                                        "other_releases": {}, "stale_adapter_links": {}}
        self.assertEqual(self.check(bodies)[1], ["oliva:drift"])
        self.assertEqual((self.published[-1]["phase"], self.published[-1]["severity"]), ("fleet_drift", "warning"))
        self.assertIn("matrix_operator.py", self.published[-1]["summary"])
        self.check(bodies)
        self.assertEqual(len(self.published), 1)
        bodies.now["oliva"]["drift"] = {}
        self.assertEqual(self.check(bodies)[1], [])
        self.assertEqual(self.published[-1]["processing_state"], "resolved")

    def test_body_drift_finds_other_releases_copies_and_stale_links(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rel_root = root / "releases"
            release = rel_root / "gateway-2026.12.13.4"
            (release / "scripts").mkdir(parents=True)
            (release / "scripts/matrix_operator.py").write_text("x")
            (release / "adapters/claude").mkdir(parents=True)
            (release / "adapters/claude/console-hook.py").write_text("x")
            home = root / "home"
            (home / ".config").mkdir(parents=True)
            (home / ".config/gateway.toml").write_text(
                f'a = ["{home}/old/matrix_operator.py", "--binding", "{home}/b.json"]\n'
                f'b = "{rel_root}/gateway-2026.12.10.8/adapters/claude/seat-proxy.py"\n'
                f'c = "{release}/scripts/matrix_operator.py"\n')
            (home / ".config/settings.json").write_text(f'{{"command": "python3 {home}/libexec/console-hook.py"}}')
            (home / ".config/gateway.toml.phaseA").write_text(f'x = "{rel_root}/gateway-2026.12.10.1/scripts/a.py"')
            (home / ".config/notes.txt").write_text("uses scripts/matrix_operator.py relative")
            (home / ".config/.tts-candidate-20261122.toml").write_text(f'c = "{home}/old/console-hook.py"')
            units = home / ".config/system"
            (units / "a.service.d").mkdir(parents=True)
            (units / "a.service").write_text(f"ExecStart=/usr/bin/python3 {home}/libexec/matrix_operator.py\n")
            (units / "a.service.d/50-release.conf").write_text(f"[Service]\nExecStart=\nExecStart={release}/scripts/matrix_operator.py\n")
            (units / "bridge.service").write_text(f"ExecStart={home}/bridge/console-hook.py\n")
            state = home / "consoles"
            (state / "53").mkdir(parents=True)
            (state / "53/adapter").symlink_to(f"{rel_root}/gateway-2026.12.10.1/adapters/claude")
            original = fleet_body.REL_ROOT
            fleet_body.REL_ROOT = rel_root
            fleet_body.RELEASE_REF = re.compile(re.escape(str(rel_root)) + r"/(gateway-[0-9.]+?)(?=/)")
            try:
                found = fleet_body.drift({"home": str(home), "search": [str(home / ".config")],
                                          "console_state": str(state), "drift_ignore": ["bridge.service"]},
                                         "gateway-2026.12.13.4")
            finally:
                fleet_body.REL_ROOT = original
                fleet_body.RELEASE_REF = re.compile(re.escape(str(original)) + r"/(gateway-[0-9.]+?)(?=/)")
            self.assertEqual(sorted(found["release_owned_copies"]),
                             [f"{home}/libexec/console-hook.py", f"{home}/old/matrix_operator.py"])
            self.assertEqual(list(found["other_releases"]), ["gateway-2026.12.10.8"])
            self.assertEqual(list(found["stale_adapter_links"]), [str(state / "53/adapter")])

    def test_fleet_history_lines_do_not_hide_the_pool_host_canary(self):
        with open(self.tmp / "releases/history.jsonl", "a") as stream:
            stream.write(json.dumps({"component": "fleet", "body": "eko", "tag": NEW, "outcome": "serving"}) + "\n")
        target = _fleet(self.tmp, Bodies({"eko": NEW}), []).target()
        self.assertEqual((target["tag"], target["canary"]), (NEW, "verified"))


class FleetBody(unittest.TestCase):
    def test_tag_pattern_does_not_match_a_longer_tag(self):
        pattern = fleet_body.tag_pattern("gateway-2026.12.10.1")
        self.assertIsNone(pattern.search("/opt/daimon-gateway/releases/gateway-2026.12.10.17/x"))
        self.assertTrue(pattern.search("/opt/daimon-gateway/releases/gateway-2026.12.10.1/x"))
        self.assertTrue(pattern.search("/var/lib/daimon-app/gateway-2026.12.10.1-conversation"))

    def test_live_files_skip_preimages_backups_and_binaries_and_rewrite_keeps_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            old = "gateway-2026.12.10.17"
            (root / "units").mkdir()
            (root / "units/gw.service").write_text(f"ExecStart=/opt/daimon-gateway/releases/{old}/daimon-gateway\n")
            (root / "units/gw.service").chmod(0o640)
            (root / "units/gw.service.before-1017").write_text(old)
            (root / "units/other.service").write_text("gateway-2026.12.10.1\n")
            (root / "units/backups").mkdir()
            (root / "units/backups/gw.service").write_text(old)
            (root / "units/blob").write_bytes(b"\0" + old.encode())
            (root / "units/daimon-seat-proxy-bridge.service").write_text(old)
            spec = {"search": [str(root / "units")]}
            files = fleet_body.live_files(spec, fleet_body.places(old))
            self.assertEqual(files, [str(root / "units/gw.service")])
            self.assertEqual([fleet_body.moved(files[0], old), fleet_body.moved(files[0], old)], [True, False])
            self.assertEqual((root / "units/gw.service").read_text(), "ExecStart=/opt/daimon-gateway/releases/serving/daimon-gateway\n")
            self.assertEqual((root / "units/gw.service").stat().st_mode & 0o777, 0o640)
            self.assertEqual((root / "units/gw.service.before-1017").read_text(), old)

    def test_what_a_unit_starts_is_what_its_last_words_say(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, rel = Path(tmp), "/opt/daimon-gateway/releases"
            unit, first, last, wrapper = (root / n for n in ("g.service", "10-a.conf", "20-b.conf", "start.sh"))
            shown = {"FragmentPath": str(unit), "DropInPaths": f"{last} {first}", "ExecStart": f"{{ path={rel}/gateway-1/daimon-gateway ; }}"}
            unit.write_text(f"[Service]\nExecStart={rel}/gateway-9/daimon-gateway x\n")
            first.write_text(f"[Service]\nExecStart=\nExecStart={rel}/gateway-8/daimon-gateway x\n")
            last.write_text(f"[Service]\nExecStart=\nExecStart={rel}/gateway-2/daimon-gateway x\n")
            with mock.patch.object(fleet_body, "ask", lambda _, name: shown[name]), mock.patch.object(fleet_body, "link", lambda _: "gateway-3"):
                spec = {"gateway_unit": "none-such-here", "search": [str(wrapper)]}
                self.assertEqual(fleet_body.starts(spec), ["gateway-2", "gateway-1"])
                last.write_text(f"[Service]\nExecStart=\nExecStart={wrapper}\n")
                shown["ExecStart"] = str(wrapper)
                self.assertEqual(fleet_body.starts(spec), [])
                wrapper.write_text(f"exec {rel}/serving/daimon-gateway x\n")
                self.assertEqual(fleet_body.starts(spec), ["gateway-3"])

    def test_create_offers_claude_with_either_authentication(self):
        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp) / "claude-owner-profile.json"
            config = Path(tmp) / "gateway.toml"
            config.write_text(f'[interaction.claude_foreground]\nworker_command = ["node", "w.mjs", "--profile", "{profile}"]\n')
            for value, expected in (({"seatProxy": {"socket": "/s"}}, ["claude"]),
                                    ({"subscriptionEmail": "a@b"}, ["claude"]),
                                    ({}, []), ({"seatProxy": {}, "subscriptionEmail": "a@b"}, [])):
                profile.write_text(json.dumps(value))
                self.assertEqual(fleet_body.create_harnesses({"config": str(config)}), expected, value)

    def test_console_check_retries_one_failed_verification_and_keeps_its_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("c.toml", "default-46.json"):
                (Path(tmp) / name).write_text(f"/opt/daimon-gateway/releases/{OLD}/x /opt/daimon-gateway/releases/serving/y {OLD}")
            spec = {"config": f"{tmp}/c.toml", "consoles": ["default-46.json"], "console_profiles": tmp,
                    "service_user": "root", "owner_profile": "/absent"}
            unverified = "check-profile: ValueError: Console subscription unverified"
            for codes, ok, attempts, detail in (([0], True, 1, ""), ([1, 0], True, 2, ""), ([1, 1], False, 2, unverified)):
                answers, pauses = list(codes), []

                def fake(argv, **_):
                    self.assertEqual((Path(argv[-1]).read_text(), Path(argv[-1]).parent.parent),  # a copy that names it, beside
                                     (f"/opt/daimon-gateway/releases/{NEW}/x /opt/daimon-gateway/releases/{NEW}/y {OLD}", Path(tmp)))
                    code = answers.pop(0) if "--check-profile" in [str(a) for a in argv] else 0
                    return subprocess.CompletedProcess(argv, code, "", unverified if code else "")
                with mock.patch.object(fleet_body, "run", fake), mock.patch.object(fleet_body, "as_user", lambda _, argv: argv):
                    checks = fleet_body.candidate_checks(spec, OLD, NEW, sleep=pauses.append)
                self.assertEqual((checks[1]["ok"], checks[1]["attempts"], checks[1]["detail"]), (ok, attempts, detail), codes)
                self.assertEqual((pauses, answers), ([10] if attempts == 2 else [], []))
            self.assertEqual(sorted(p.name for p in Path(tmp).iterdir()), ["c.toml", "default-46.json"])
            self.assertNotIn(NEW, Path(tmp, "c.toml").read_text())


# A Gateway stand-in: "deaf" ignores SIGTERM, as one whose store is held by a read.
_STAND_IN = ("import signal,sys,time\n"
             "if sys.argv[1] == 'deaf': signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
             "print('up', flush=True)\n"
             "while True: time.sleep(.05)\n")


class _Unit:
    """What systemd does with one unit in a restart, over real processes."""

    def __init__(self, first, then):
        self.next, self.asked = [first, then], []
        self.main = self.active = None
        self.start()

    def start(self):
        self.main = subprocess.Popen([sys.executable, "-c", _STAND_IN, self.next.pop(0)], stdout=subprocess.PIPE)
        self.main.stdout.readline()
        self.active = True

    def _restart(self):
        self.active = False
        self.main.terminate()
        self.main.wait()
        self.main.stdout.close()
        self.start()

    def service(self, *args, timeout=18):
        self.asked.append((args, timeout))
        if args[0] == "restart":
            job = threading.Thread(target=self._restart, daemon=True)
            job.start()
            if "--no-block" not in args:
                job.join()
        if args[0] == "show":
            return {"MainPID": str(self.main.pid), "ActiveState": "active" if self.active else "deactivating"}[args[3]]
        return ""

    def close(self):
        self.main.kill()
        self.main.wait()
        self.main.stdout.close()


class FailedStop(unittest.TestCase):
    """A Gateway that failed is replaced soon, also when it ignores SIGTERM; workers stay."""

    def setUp(self):
        self.sel = _load_selector()
        self.sel.FAILED_STOP_SECONDS = 1
        self.worker = subprocess.Popen([sys.executable, "-c", _STAND_IN, "worker"], stdout=subprocess.PIPE)
        self.worker.stdout.readline()
        self.addCleanup(self.worker.stdout.close)
        self.addCleanup(self.worker.wait)
        self.addCleanup(self.worker.kill)

    def unit(self, first, then="polite"):
        unit = _Unit(first, then)
        self.addCleanup(unit.close)
        self.sel.service = unit.service
        return unit

    def test_the_stop_time_of_a_failed_gateway(self):
        self.assertEqual(_load_selector().FAILED_STOP_SECONDS, 15)

    def test_a_deaf_candidate_is_replaced_and_its_worker_stays(self):
        unit = self.unit("deaf")
        deaf, start = unit.main, time.monotonic()
        self.assertTrue(self.sel.restart("gateway.service", deaf.pid))
        self.assertLess(time.monotonic() - start, 5)
        self.assertEqual(deaf.returncode, -signal.SIGKILL)
        self.assertNotEqual(unit.main.pid, deaf.pid)
        self.assertIsNone(unit.main.poll())
        self.assertIsNone(self.worker.poll())

    def test_a_candidate_that_ends_by_itself_is_not_killed(self):
        unit = self.unit("polite")
        first = unit.main
        self.assertFalse(self.sel.restart("gateway.service", first.pid))
        self.assertEqual(first.returncode, -signal.SIGTERM)

    def test_a_normal_roll_keeps_the_time_of_the_unit(self):
        unit = self.unit("polite")
        first = unit.main
        self.assertFalse(self.sel.restart("gateway.service"))
        self.assertEqual(unit.asked, [(("restart", "gateway.service"), 90)])
        self.assertEqual(first.returncode, -signal.SIGTERM)

    def test_only_the_process_that_still_serves_is_killed(self):
        unit = self.unit("polite")
        self.assertFalse(self.sel.end_main("gateway.service", self.worker.pid))
        self.assertIsNone(self.worker.poll())
        self.assertIsNone(unit.main.poll())

    def roll(self, tmp, unit, hung=False):
        """The selection itself; the reads of the host are stand-ins."""
        sel, tmp = self.sel, Path(tmp)
        old, new = tmp / "g-1", tmp / "g-2"
        for release in (old, new):
            release.mkdir()
            (release / "daimon-gateway").write_text(release.name)
            (release / "gateway.toml").write_text("")
        selector = tmp / "selector.conf"
        before = sel.selection(old / "daimon-gateway", old / "gateway.toml")
        selector.write_bytes(before)
        host = mock.Mock(unit="gateway.service", listener="gateway.socket", selector=selector, activity_unit=None,
                         socket=tmp / "s.sock", config={"codex": {"binary": "codex"}})
        for name, value in {"protected_pids": {}, "owned_listener": 1, "resident_rows": {}, "reconcile_native": True,
                            "verify_resident_adoptions": {}, "cgroup_of": "/gateway", "observe": {"turns": []},
                            "db_state": {"owned": [], "max_turn_id": 0}, "carry_unconfirmed_collectors": []}.items():
            setattr(sel, name, mock.Mock(return_value=value))
        show = unit.service
        sel.service = lambda *a, **k: "active" if a[:2] == ("show", host.listener) else show(*a, **k)

        def verify_selected(_host, binary, _profile):
            if binary.parent == new and not hung:
                raise TimeoutError("timed out")
            return unit.main.pid
        sel.verify_selected = verify_selected
        live = (unit.main.pid, old / "daimon-gateway", old / "gateway.toml")
        chosen = (new / "daimon-gateway", new / "gateway.toml", "0" * 64)
        try:
            sel.roll_preflighted(host, live, chosen, "fence", lambda: None, None, hung)
        finally:
            self.receipt = json.loads((new / "rolling-selection-receipt.json").read_text())
            self.restored = selector.read_bytes() == before

    def test_a_deaf_candidate_that_fails_its_check_gives_way_to_the_predecessor(self):
        unit = self.unit("polite", "deaf")
        unit.next.append("polite")
        with tempfile.TemporaryDirectory() as tmp:
            start = time.monotonic()
            with self.assertRaises(TimeoutError):
                self.roll(tmp, unit)
        self.assertLess(time.monotonic() - start, 8)
        self.assertEqual(self.receipt["phase"], "compatible-rollback-observed")
        self.assertTrue(self.receipt["candidate_killed"])
        self.assertFalse(self.receipt["predecessor_killed"])
        self.assertEqual(self.receipt["rollback_pid"], unit.main.pid)
        self.assertTrue(self.restored)
        self.assertIsNone(self.worker.poll())
        # The roll onto the candidate kept the time of the unit.
        self.assertIn((("restart", "gateway.service"), 90), unit.asked)

    def test_a_rollback_replaces_a_deaf_gateway(self):
        unit = self.unit("deaf")
        with tempfile.TemporaryDirectory() as tmp:
            self.roll(tmp, unit, hung=True)
        self.assertEqual(self.receipt["phase"], "serving")
        self.assertTrue(self.receipt["predecessor_silent"] and self.receipt["predecessor_killed"])
        self.assertIsNone(self.worker.poll())

    def test_the_selection_is_put_right_with_nothing_or_with_the_same_running(self):
        """After a cut: `settle` starts a Gateway that is down, and never restarts or replaces one that runs."""
        with tempfile.TemporaryDirectory() as tmp:
            sel, tmp = self.sel, Path(tmp).resolve()
            binary, profile, other = tmp / "g-2/daimon-gateway", tmp / "g-2/gateway.toml", tmp / "g-1/daimon-gateway"
            for path in (binary, other):
                path.parent.mkdir()
                path.write_text("#!/bin/sh\n")
                path.chmod(0o700)
            host = mock.Mock(unit="g", listener="g.socket", selector=tmp / "d/selector.conf")
            did, runs = [], []
            sel.load_host, sel.service = (lambda _: host), (lambda *a, **_: did.append(a[0]) or "")
            sel.pid, sel.argv, sel.prop = (lambda _: len(runs)), (lambda _: runs), (lambda *_: "inactive")
            sel.verify_selected = lambda *_: did.append("verified")
            sel.settle(binary, profile, sel.digest(binary))
            self.assertEqual(did, ["daemon-reload", "start", "reset-failed", "restart", "verified"])
            self.assertEqual(sel.selected_exec(host.selector.read_bytes()), (binary, profile))
            host.selector.write_bytes(sel.selection(other, profile))
            did[:], runs[:] = [], [str(binary), str(profile)]
            sel.settle(binary, profile, sel.digest(binary))
            self.assertEqual((did, sel.selected_exec(host.selector.read_bytes())), (["daemon-reload"], (binary, profile)))
            runs[0] = str(other)
            self.assertRaisesRegex(RuntimeError, "Another binary serves", sel.settle, binary, profile, sel.digest(binary))
            self.assertRaisesRegex(RuntimeError, "SHA-256", sel.settle, binary, profile, "0")
            self.assertEqual(sel.parse(["--settle", "b", "p", "s"])["action"], "settle")

    def test_silence_is_no_answer_or_only_busy(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "daimon-gateway"
            for script, silent in (("exec sleep 5", True), ("echo 'Error: control busy' >&2; exit 1", True),
                                   ("echo '{\"ok\":true}'", False), ("echo 'Error: unknown rollout' >&2; exit 1", False)):
                binary.write_text(f"#!/bin/sh\n{script}\n")
                binary.chmod(0o700)
                self.assertEqual(self.sel.silent(binary, "g.toml", seconds=.3, ask=.5, sleep=lambda _s: None), silent, script)

    def test_a_rollback_asks_no_fence_of_a_silent_gateway(self):
        for fence, answers, fenced in ((None, True, False), (None, False, True), ("given", True, True)):
            sel = _load_selector()
            sel.silent = lambda *_a, answers=answers: answers
            sel.collector_fence = mock.MagicMock()
            sel.collector_fence.return_value.__enter__.return_value = ("rollout", mock.Mock())
            sel.roll_preflighted = mock.Mock()
            sel.load_host = mock.Mock(return_value=mock.Mock(config={"db_path": "j"}))
            sel.prop = lambda _unit, key: "active" if key == "ActiveState" else ""
            sel.pid, sel.digest, sel.receiving_roots = (lambda _u: 7), (lambda _p: "sha"), (lambda *_a: {})
            sel.subprocess = mock.Mock()
            with tempfile.TemporaryDirectory() as tmp:
                old, new = Path(tmp).resolve() / "old", Path(tmp).resolve() / "new"
                old.write_text('db_path = "j"')
                sel.argv = lambda _pid: ["/old-binary", str(old)]
                sel.roll("/new-binary", new, "sha", fence)
            self.assertEqual(sel.collector_fence.called, fenced)
            self.assertEqual(sel.roll_preflighted.call_args.args[-1], not fenced)


@unittest.skipUnless(shutil.which("systemd-run") and subprocess.run(
    ["systemctl", "--user", "show", "-p", "Version"], env=dict(os.environ, **dd.user_env()),
    capture_output=True).returncode == 0, "no systemd user manager")
class FailedStopUnderSystemd(unittest.TestCase):
    """The same over two private transient units: a deaf main process and a worker in its own unit."""

    def test_only_the_main_process_is_killed(self):
        sel = _load_selector()
        sel.FAILED_STOP_SECONDS = 2
        name = f"daimon-deploy-test-{uuid.uuid4().hex}"
        env = dict(os.environ, **dd.user_env())
        with tempfile.TemporaryDirectory() as tmp:
            program, once = Path(tmp) / "main.py", Path(tmp) / "once"
            # Deaf the first time, polite after it.
            program.write_text("import os,signal,sys,time\n"
                               "if sys.argv[1:] and not os.path.exists(sys.argv[1]):\n"
                               "    signal.signal(signal.SIGTERM, signal.SIG_IGN); open(sys.argv[1], 'w').close()\n"
                               "while True: time.sleep(.05)\n")
            gateway, worker = f"{name}.service", f"{name}-worker.service"
            try:
                for unit, args in ((gateway, [str(once)]), (worker, [])):
                    subprocess.run(["systemd-run", "--user", "--quiet", f"--unit={unit}", "-p", "TimeoutStopSec=90",
                                    "-p", "Restart=on-failure", sys.executable, str(program), *args], env=env, check=True)
                limit = time.monotonic() + 10
                while not once.exists() and time.monotonic() < limit:
                    time.sleep(.05)
                deaf, working, start = sel.pid(gateway), sel.pid(worker), time.monotonic()
                self.assertTrue(deaf and working)
                self.assertTrue(sel.restart(gateway, deaf))
                self.assertLess(time.monotonic() - start, 8)
                self.assertNotIn(sel.pid(gateway), (0, deaf))
                self.assertFalse(Path(f"/proc/{deaf}").exists())
                self.assertEqual(sel.pid(worker), working)
            finally:
                subprocess.run(["systemctl", "--user", "stop", gateway, worker], env=env, capture_output=True)


class WatchAndRollback(unittest.TestCase):
    """A busy owner socket is retried; a failed rollback selection is retried and leaves true links."""

    def fake_control(self, tmp, failures):
        count = Path(tmp) / "count"
        count.write_text("0")
        binary = Path(tmp) / "daimon-gateway"
        binary.write_text("#!/bin/sh\n"
                          f"n=$(cat {count}); n=$((n+1)); echo $n > {count}\n"
                          f'if [ "$n" -le {failures} ]; then echo "Error: Broken pipe (os error 32)" >&2; exit 1; fi\n'
                          "echo '{\"ok\":true,\"result\":{}}'\n")
        binary.chmod(0o700)
        return binary, count

    def test_a_busy_owner_socket_is_retried_before_the_watch_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, count = self.fake_control(tmp, 2)
            self.assertTrue(dd.owner_control_ok(binary, Path(tmp) / "g.toml", sleep=lambda _s: None))
            self.assertEqual(count.read_text().strip(), "3")

    def test_owner_control_that_never_answers_still_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary, count = self.fake_control(tmp, 99)
            self.assertFalse(dd.owner_control_ok(binary, Path(tmp) / "g.toml", sleep=lambda _s: None))
            self.assertEqual(count.read_text().strip(), str(dd.OWNER_CONTROL_ATTEMPTS))

    def test_a_refused_rollback_selection_is_retried(self):
        with tempfile.TemporaryDirectory() as tmp:
            gateway = dd.Gateway({"releases": tmp, "repo": tmp})
            answers, slept = [False, True], []
            gateway.select = lambda release, sha, fence=None: answers.pop(0)
            self.assertEqual(gateway.select_rollback(Path(tmp), "f" * 64, sleep=slept.append), 2)
            self.assertEqual(len(slept), 1)
            gateway.select = lambda release, sha, fence=None: False
            self.assertIsNone(gateway.select_rollback(Path(tmp), "f" * 64, sleep=lambda _s: None))

    @contextlib.contextmanager
    def rollback_to_a_release_with_bindings(self):
        """A `previous` as a deploy renders it: a Claude and an ACP worker, each with its profile and its binding."""
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp).resolve()
            releases = home / "releases"
            serving, previous = releases / "gateway-2", releases / "gateway-1"
            for release in (serving, previous):
                for part in ("claude", "acp"):
                    (release / "adapters" / part).mkdir(parents=True)
                (release / "daimon-gateway").write_text("")
            dd.set_link(releases, "current", serving)
            dd.set_link(releases, "previous", previous)
            at = types.SimpleNamespace(home=home, previous=previous, selected=[], force=False)
            at.claude, at.qwen = previous / "claude-owner-profile.json", previous / "qwen-owner-profile.json"
            claude = previous / "adapters/claude/gateway-worker.mjs"
            at.bindings = {name: home / f"binding.{name}.json" for name in ("claude", "acp")}
            at.config = previous / "gateway.toml"
            at.config.write_text(f"""
[interaction.claude_foreground]
worker_command = ["/usr/bin/node", "{claude}", "--profile", "{at.claude}", "--topic-models-v1"]
worker_preflight_command = ["/usr/bin/node", "{claude}", "--check-profile", "{at.claude}"]
[interaction.qwen_foreground]
worker_command = ["/usr/bin/node", "{previous}/adapters/acp/qwen-gateway-worker.mjs", "--profile", "{at.qwen}"]
[interaction.goose_foreground]
worker_command = ["/usr/bin/python3", "-B", "{previous}/canary.py"]
""")
            at.binds = lambda name, schema: at.bindings[name].write_text(json.dumps({"schema": schema, "being_ref": "private-being"}))
            for name in at.bindings:
                at.binds(name, self.V3)
            at.claude.write_text(json.dumps({"sharedDmk": {"command": ["dmk"], "bindingFile": str(at.bindings["claude"]), "bodyRef": "b"}}))
            at.qwen.write_text(json.dumps({"sharedMemory": {"bindingFile": str(at.bindings["acp"])}}))
            gateway = dd.Gateway({"releases": str(releases), "repo": tmp, "unit": "gateway.service"}, {"none": True})
            gateway.live = gateway.running = lambda: {"exe": str(serving / "daimon-gateway"), "binary": "b", "profile": "p", "pid": 0}
            gateway.selected = lambda: [serving]
            gateway.select_rollback = lambda release, sha: at.selected.append(Path(release).name)  # None: it failed

            def rollback(**how):
                """What it said, and whether it had begun to go back."""
                before = len(at.selected)
                (releases / "next").unlink(missing_ok=True)
                with mock.patch.object(dd, "refuse_inside"), self.assertRaises(dd.Refused) as refused:
                    gateway.rollback(0, **how)
                return str(refused.exception), len(at.selected) > before
            at.rollback = rollback
            yield at

    V3, V4 = ("hmk" + ".deep-recall.binding/v1", "dmk.deep-recall.binding/v1")

    def test_a_rollback_with_converted_bindings_is_refused(self):
        with self.rollback_to_a_release_with_bindings() as at:
            self.assertTrue(at.rollback()[1])
            for name in at.bindings:
                at.binds(name, self.V4)
            text, began = at.rollback()
            self.assertFalse(began)
            for said in (*at.bindings.values(), at.claude, at.qwen, "reads both names"):
                self.assertIn(str(said), text)
            order = [text.index(step) for step in ("`step3 --back`", "this rollback", "`gateway --back`")]
            self.assertEqual(order, sorted(order))
            self.assertTrue(at.rollback(force=True)[1])
            # One of them is enough, and it is the one that is named.
            at.binds("claude", self.V3)
            text, began = at.rollback()
            self.assertFalse(began)
            self.assertIn(f"{at.bindings['acp']} of", text)
            self.assertNotIn(f"{at.bindings['claude']} of", text)
            at.binds("acp", self.V3)
            self.assertTrue(at.rollback()[1])

    def test_a_rollback_is_refused_where_the_bindings_cannot_be_looked_at(self):
        with self.rollback_to_a_release_with_bindings() as at:
            # What no worker command names is not of the bindings, whatever it holds.
            (at.previous / "broken.json").write_text("{")
            (at.previous / "receipt.json").write_text(json.dumps({"bindingFile": str(at.home)}))
            self.assertTrue(at.rollback()[1])
            needed = (at.config, at.claude, at.qwen, *at.bindings.values())
            for file in needed:
                whole = file.read_text()
                spoilt = [None, "", '{"secret-word', "[]", '"secret-word"']
                if file in at.bindings.values():
                    # The last: the binding of another protocol.
                    spoilt = [*spoilt, "{}", '{"schema": 1}', '{"schema": "secret-word/v1"}', '{"schema": "dm.agent-chat.binding/v1"}']
                for text in spoilt:
                    file.unlink()
                    if text is None:
                        file.mkdir()  # there, and no file
                    elif not (file == at.config and text in ("", "[]")):
                        file.write_text(text)
                    said, began = at.rollback()
                    self.assertFalse(began, (file.name, text))
                    self.assertIn(str(file), said)
                    self.assertNotIn("secret-word", said)
                    self.assertNotIn("private-being", said)
                    self.assertTrue(at.rollback(force=True)[1])
                    file.rmdir() if text is None else file.unlink(missing_ok=True)
                    file.write_text(whole)
            whole = at.claude.read_text()
            at.claude.unlink()
            self.assertFalse(at.rollback()[1])
            at.claude.write_text(whole)
            # A binding that is not there serves neither release: it keeps nobody from going back. A link to nowhere is there.
            at.bindings["acp"].unlink()
            self.assertTrue(at.rollback()[1])
            at.bindings["acp"].symlink_to(at.home / "nowhere")
            self.assertFalse(at.rollback()[1])
            at.bindings["acp"].unlink()
            # One that cannot be looked at is not one that is not there.
            at.binds("acp", self.V4)
            lstat = os.lstat

            def denied(path, *rest, **how):
                if str(path) == str(at.bindings["acp"]):
                    raise PermissionError(13, "Permission denied", str(path))
                return lstat(path, *rest, **how)
            with mock.patch.object(dd.os, "lstat", denied):
                text, began = at.rollback()
                self.assertFalse(began)
                self.assertIn(f"{at.bindings['acp']} of", text)
                self.assertIn("Permission denied", text)


class NativeObservation(unittest.TestCase):
    """The selector's read of live native Codex turns."""

    @classmethod
    def setUpClass(cls):
        cls.sel = _load_selector()

    class Reader:
        def __init__(self, pages):
            self.pages, self.calls = pages, 0

        def rpc(self, method, params):
            self.calls += 1
            return self.pages[self.calls - 1]

    def test_the_newest_running_turn_is_found(self):
        reader = self.Reader([{"data": [{"id": "t9", "status": "inProgress"}, {"id": "t8", "status": "completed"}],
                               "nextCursor": "c"}])
        self.assertEqual(self.sel.live_turns(reader, "thread"), ["t9"])
        self.assertEqual(reader.calls, 1)

    def test_a_thread_whose_newest_turn_finished_has_no_live_turn(self):
        finished = {"data": [{"id": f"t{n}", "status": "completed"} for n in range(20)], "nextCursor": "c"}
        reader = self.Reader([finished] * 6)
        self.assertEqual(self.sel.live_turns(reader, "thread"), [])
        self.assertEqual(reader.calls, 1, "older pages cannot hold a live turn")

    def test_settled_thread_states_are_not_read(self):
        self.assertEqual(set(self.sel.SETTLED_THREAD_STATES), {"idle", "notLoaded", "systemError"})


class InABody(unittest.TestCase):
    """The same acts as here, in one body that is named."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        _release(self.tmp, NEW)
        self.bodies = Bodies({"eko": OLD, "oliva": OLD})
        self.section = {"bodies": [{"name": "eko"}, {"name": "oliva", "hold": "its own change"}], "state_dir": str(self.tmp / "state")}
        packages = self.tmp / "packages"
        packages.mkdir()
        (packages / "core-cccccccc.tgz").write_bytes(b"the core")
        (packages / "core-cccccccc.json").write_text(json.dumps({"name": "core-cccccccc", "commit": "c" * 40, "sha256": "d" * 64}))
        self.cfg = {"gateway": {"releases": str(self.tmp / "releases"), "repo": "x"}, "core": {"releases": str(self.tmp / "core"), "packages": str(packages)},
                    "fleet": self.section}

    def main(self, *argv):
        """(exit code, what was printed) of the whole command."""
        out = io.StringIO()
        with mock.patch.object(fleet.Route, "__call__", lambda _, *a, **k: self.bodies(*a, **k)), mock.patch.object(dd, "load_config", lambda: self.cfg), \
                mock.patch.object(dd.Core, "commit", lambda _, value: value[0] * 40), contextlib.redirect_stdout(out):
            code = dd.main(argv)
        said = out.getvalue()
        return code, json.loads(said[said.index("{\n"):]) if "{\n" in said else said

    def test_a_release_goes_in_whole_once_and_then_serves(self):
        code, out = self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")
        self.assertEqual((code, out["body"], out["outcome"]), (0, "eko", "serving"))
        self.assertEqual([a[1] for a in self.bodies.asked], ["mkdir", "dd", "tar", "rm", "install", "rm", "serve"])
        with tarfile.open(fileobj=io.BytesIO(self.bodies.sent)) as kit:
            self.assertEqual(json.loads(kit.extractfile("body.json").read()), {"name": "eko", "tag": NEW})
        self.bodies.now["eko"]["staged"], self.bodies.asked = [OLD, NEW], []
        self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")
        self.assertEqual(self.bodies.asked, [("eko", "serve", NEW)])
        self.main("gateway", "rollback", "--body", "eko")
        self.assertEqual(self.bodies.asked[1:], [("eko", "back")])

    def test_the_core_goes_by_its_commit(self):
        for argv, asked in ((("install", "--commit", "c"), ("install", "core-cccccccc", "d" * 64, "/root/fleet-core-cccccccc/sent")),
                            (("ready", "--commit", "c"), ("ready", "core-cccccccc")), (("use", "--none"), ("use", "none")), (("status",), ("status",))):
            self.assertEqual(self.main("core", *argv, "--body", "eko")[0], 0)
            self.assertEqual(self.bodies.asked[-1], ("eko", "core", *asked))
        self.assertEqual(self.bodies.sent, b"the core")

    def test_what_the_body_says_is_the_end_of_it(self):
        self.bodies.answer = (75, {"outcome": "deferred_busy"})
        self.bodies.now["eko"]["staged"].append(NEW)
        self.assertEqual(self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")[0], 75)
        self.bodies.lost = True  # it was done, and the answer does not arrive: what it has now is said, and nothing is kept of it here
        code, out = self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")
        self.assertEqual((code, out["outcome"], out["now"]["tag"]), (255, "unknown", NEW))
        self.bodies.lost, self.bodies.answer = False, (0, {"outcome": "serving"})
        self.assertEqual(self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")[0], 0)

    def test_what_is_refused_asks_the_body_for_nothing(self):
        for argv in ("gateway deploy --tag gateway-2026.12.13.4 --body ekko", "gateway deploy --tag gateway-2026.12.13.4 --body oliva", "gateway rollback --body oliva",
                     "gateway deploy --tag gateway-2026.12.13.5 --body eko", "gateway deploy --body eko", "core use --body eko", "core use --commit c --none --body eko",
                     "core install --body eko", "core install --commit a --body eko", "gateway deploy --tag gateway-2026.12.13.4 --body eko --at-rest"):
            self.assertEqual(self.main(*argv.split())[0], dd.EXIT_PRECONDITION, argv)
        _release_line = json.dumps({"tag": NEW, "outcome": "serving", "canary": "failed"}) + "\n"
        with open(self.tmp / "releases/history.jsonl", "a") as out:
            out.write(_release_line)
        self.assertIn("canary", self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")[1])
        self.assertEqual(self.bodies.asked, [])
        self.assertEqual(self.main("gateway", "deploy", "--tag", NEW, "--body", "oliva", "--force")[0], 0)

    def test_a_dry_run_changes_nothing(self):
        def there():
            return {str(p): p.lstat().st_mtime_ns for p in self.tmp.rglob("*")}
        before = there()
        for act in (("deploy", "--tag", NEW), ("rollback",)):
            code, out = self.main("gateway", *act, "--body", "eko", "--dry-run")
            self.assertEqual((code, out["from"], out["to"]), (0, OLD, NEW if act[1:] else None))
        self.assertEqual((there(), self.bodies.asked), (before, []))

    def test_the_timer_says_with_its_code_that_a_body_needs_somebody(self):
        for now, code in (({"tag": OLD}, 0), ({"tag": OLD, "next": NEW}, dd.EXIT_BODY), ({"tag": None}, dd.EXIT_BODY)):
            self.bodies.now["eko"] = now
            self.assertEqual(self.main("fleet", "check")[0], code)
        self.assertEqual(self.bodies.asked, [])


class Options(unittest.TestCase):
    """An option that would not be used is refused, and a dry run is decided before anything is built, fetched or launched."""

    def main(self, *argv, cfg=None):
        self.ran = []
        with mock.patch.object(dd, "load_config", lambda: cfg or {"gateway": {}}), mock.patch.object(dd, "Gateway", lambda *_: None), \
                mock.patch.object(dd, "run", lambda *a, **k: self.ran.append(a)), mock.patch.object(dd, "git", lambda *a, **k: self.ran.append(a)):
            return dd.main(argv)

    def test_what_is_not_used_is_refused(self):
        for argv in ("gateway deploy", "gateway rollback --dry-run", "core use", "core use --none --commit x", "core build", "gateway gc --apply --dry-run",
                     "core install --commit x --dry-run", "core build --commit x --launch", "gateway use", "fleet install", "fleet check --dry-run",
                     "teledaimon deploy --launch --dry-run", "gateway deploy --tag gateway-2026.12.13.4 --launch --dry-run", "teledaimon rollback"):
            self.assertEqual((self.main(*argv.split()), self.ran), (dd.EXIT_PRECONDITION, []), argv)

    def test_a_dry_deploy_of_what_is_not_built_does_not_build_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            gateway = dd.Gateway.__new__(dd.Gateway)
            gateway.releases, gateway.unit = Path(tmp), "x"
            with mock.patch.object(dd, "refuse_inside", lambda _: None), mock.patch.object(gateway, "build", lambda _: self.fail("it builds")), \
                    self.assertRaisesRegex(dd.Refused, "is not built"):
                gateway.deploy("gateway-2026.12.13.4", 1, 1, dry_run=True)
            self.assertEqual(list(Path(tmp).iterdir()), [])


class Cut(BaseException):
    """The process, or the machine, ends here."""


POPEN = subprocess.Popen
ONE, TWO, THREE = (f"gateway-2026.12.01.{n}" for n in (1, 2, 3))


class NeverANewCoreWithAnEarlierGateway:
    """Three releases of the Gateway, each with the core of its commit and of those before, and the rule of the core over the links that are
    written. At every write, before and after it: no core serves that the Gateway does not carry, and none that it does not carry could be chosen."""

    def world(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.gateways, self.cores = self.tmp / "rel", self.tmp / "cores"
        for n, tag in enumerate((ONE, TWO, THREE)):
            (self.gateways / tag).mkdir(parents=True)
            (self.gateways / tag / "release.json").write_text(json.dumps({"tag": tag, "commit": "abc"[n] * 40}))
            (self.gateways / tag / "holds").write_text("".join(f"{c * 8}\n" for c in "abc"[:n + 1]))
        for letter in "abc":
            (self.cores / f"core-{letter * 8}").mkdir(parents=True)
        (self.cores / "gateway").symlink_to(self.gateways)
        self.of = core_release.topics_of(core_release.TOPIC / "releases.py", self.cores)
        self.topics = {}  # {a release of the core: the Topics that still run it}
        self.runs, self.bad, self.left = ONE, set(), None
        self.enterContext(mock.patch.object(core_release, "runs", lambda _: {**({now: []} if (now := self.core()) else {}), **self.topics}))

    def core(self):
        return core_release.serving(self.cores)

    def use(self, letter):
        """`daimon-release use`, with its own lock and rule. Whether it was let."""
        name = f"core-{letter * 8}"
        with contextlib.closing(self.of.alone()):
            if self.of.past_the_gateway(name):
                return False
            (self.cores / "current").unlink(missing_ok=True)
            (self.cores / "current").symlink_to(name)
        return True

    def step(self, act):
        if self.left is not None:
            self.left -= 1
            if self.left < 0:
                raise Cut
        self.look()
        out = act()
        self.look()
        return out

    def look(self):
        """Of what runs, and of what would start if that fell now."""
        if not self.gateways.joinpath("current").is_symlink():
            return
        for gateway in filter(None, {self.runs, self.would_start()}):
            carries = self.of.carried(self.gateways / gateway)
            for name in (self.core(), *self.topics):
                self.assertTrue(name is None or name in carries, f"{name} with {gateway}")
            for letter in "abc":
                if not self.of.past_the_gateway(f"core-{letter * 8}"):
                    self.assertIn(f"core-{letter * 8}", carries, f"it could be chosen with {gateway}")

    def start(self):
        """The unit falls, or the machine starts again."""
        self.runs = None if (tag := self.would_start()) in self.bad else tag

    def links(self):
        return (*(int(os.path.realpath(p)[-1]) if (p := self.gateways / name).is_symlink() else None for name in ("current", "previous")),
                int(to[0][-1]) if (to := dd.going(self.gateways)) else None)

    def test_up_the_core_after_it_down_the_core_before(self):
        self.go(TWO)
        self.assertEqual((self.runs, self.links()), (TWO, (2, 1, None)))
        self.assertFalse(self.use("c"))
        self.assertTrue(self.use("b"))
        with self.assertRaisesRegex(self.Refused, "core-bbbbbbbb: 0 Topics, and it is the one that serves"):
            self.back()
        self.assertTrue(self.use("a"))
        self.topics = {"core-bbbbbbbb": ["t1", "t2"]}
        with self.assertRaisesRegex(self.Refused, r"core-bbbbbbbb: 2 Topics \(t1, t2\)"):
            self.back()
        self.assertEqual((self.runs, self.links()), (TWO, (2, 1, None)))
        self.topics = {}
        self.back()
        self.assertEqual((self.runs, self.links()), (ONE, (1, None, None)))
        with self.assertRaises(self.Refused):  # one change back, and not one more each time that it is asked
            self.back()
        self.assertFalse(self.use("b"))

    def test_a_cut_at_any_step_and_the_same_again_or_another(self):
        for first, core, then, end in ((TWO, "a", TWO, 2), (TWO, "a", "back", 1), (TWO, "a", THREE, 3), (ONE, "a", ONE, 1), (ONE, "a", "back", 1),
                                       (ONE, "a", TWO, 2), (ONE, "a", THREE, 3)):
            cuts = 0
            for steps in range(60):
                self.reset()
                if first == ONE:
                    self.go(TWO)
                self.use(core)
                self.left = steps
                try:
                    self.go(first)
                    break
                except Cut:
                    cuts += 1
                self.left = None
                with self.subTest(first=first, then=then, steps=steps):
                    self.look()
                    self.edit(f"by a person after cut {steps}")
                    if then == "back" and not self.links()[2] and not self.links()[1]:
                        continue  # nothing had begun, and nothing was before
                    was = self.links()
                    self.back() if then == "back" else self.go(then)
                    # Where the change down had ended, or none had begun, `back` is of the one before.
                    self.assertEqual(self.links()[0], end if was[2] or then != "back" else was[1])
                    self.assertEqual((int(self.runs[-1]), self.links()[2]), (self.links()[0], None))
                    self.edited(f"by a person after cut {steps}")
                    self.look()
            self.assertGreaterEqual(cuts, 4, (first, then))

    def test_the_one_that_worked_comes_back_when_the_other_does_not_serve(self):
        for first, core in ((TWO, "a"), (ONE, "a")):  # up and down
            for steps in (None, *range(40)):
                self.reset()
                if first == ONE:
                    self.go(TWO)
                self.use(core)
                worked, was = self.runs, self.links()
                self.bad, self.left = {first}, steps
                try:
                    with self.assertRaisesRegex(self.Refused, self.CAME_BACK):
                        self.go(first)
                    self.assertEqual((self.runs, self.links()), (worked, (int(worked[-1]), *was[1:])))
                    if steps is not None:
                        break
                except Cut:
                    self.look()
                    self.bad, self.left = set(), None
                    self.go(first)
                    self.assertEqual((self.runs, self.links()[0], self.links()[2]), (first, int(first[-1]), None))
            self.assertGreaterEqual(steps, 4)

    def test_neither_serves_and_a_later_one_does(self):
        self.go(TWO)
        self.use("b")
        self.bad = {TWO, THREE}
        with self.assertRaisesRegex(self.Refused, self.NEITHER):
            self.go(THREE)
        self.bad = set()
        self.assertEqual(self.links()[0], 2)
        self.assertFalse(self.use("c"))
        self.back()
        self.assertEqual((self.runs, self.links()), (TWO, (2, 1, None)))
        self.go(TWO)  # where it is already
        self.assertEqual((self.runs, self.links()), (TWO, (2, 1, None)))

    def test_one_from_before_holds_is_known_to_carry_only_its_own(self):
        self.go(TWO)
        self.use("a")
        (self.gateways / ONE / "holds").unlink()
        self.back()
        (self.gateways / ONE / "release.json").write_text(json.dumps({"tag": ONE, "commit": "d" * 40}))
        self.assertFalse(self.use("a"))


    def test_a_choice_that_goes_on_and_the_end_of_a_change_are_one_after_the_other(self):
        """SabioAstra 3.1: a `use` that has read `current`, and the change down that ends before it reads `next`."""
        self.go(TWO)
        self.use("a")
        self.topics = {}
        real, ends = self.of.carried, []

        def carried(gateway):
            said = real(gateway)
            if not ends:
                ends.append("now")
                try:
                    self.go(ONE)
                    ends.append("it ended meanwhile")
                except self.Refused as why:
                    ends.append(str(why))
            return said
        with mock.patch.object(self.of, "carried", carried):
            self.assertTrue(self.use("b"))
        self.assertIn("goes on", ends[1])
        self.look()

    def cut(self, tag, steps):
        """TAG asked, and cut after STEPS. Whether it was: False where it got to its end before."""
        self.left = steps
        try:
            self.go(tag)
        except Cut:
            return True
        finally:
            self.left = None
        return False

    def test_the_way_back_is_known_after_a_cut_of_it_and_the_later_one_again(self):
        for steps in range(60):
            self.reset()
            self.go(TWO)
            self.use("a")
            was_cut = self.cut(ONE, steps)
            with self.subTest(steps=steps):
                self.go(TWO)
                self.assertEqual((self.runs, self.links()), (TWO, (2, 1, None)))
                self.back()
                self.assertEqual((self.runs, self.links()), (ONE, (1, None, None)))
                with self.assertRaises(self.Refused):
                    self.back()
            if not was_cut:
                break
        self.assertGreaterEqual(steps, 4)

    def test_two_cuts_in_a_row_and_what_starts_by_itself_then(self):
        """SabioAstra 3.3: what a change left for the next start is still named after the change that came upon it was cut too."""
        for first, second in ((ONE, TWO), (TWO, ONE), (ONE, THREE)):
            one = goes_on = 0
            while goes_on is not False:
                for two in itertools.count():
                    self.reset()
                    self.go(TWO)
                    if first == TWO:
                        self.go(ONE)
                    self.use("a")
                    goes_on = self.cut(first, one)
                    ended = not self.cut(second, two)
                    with self.subTest(first=first, second=second, one=one, two=two):
                        self.look()
                        self.use("b")
                        self.start()
                        self.look()
                        if self.core() == "core-aaaaaaaa":
                            self.go(second)
                            self.assertEqual((self.runs, self.links()[0], self.links()[2]), (second, int(second[-1]), None))
                            self.start()
                            self.look()
                    if ended:
                        break
                one += 1
            self.assertGreaterEqual(one, 5)

    def test_a_gateway_that_is_down(self):
        """SabioAstra 3.5: up, down and back from what is written, with no process."""
        for then in (TWO, ONE, THREE, "back"):
            for steps in itertools.count():
                self.reset()
                self.go(TWO)
                self.use("a")
                if not self.cut(ONE, steps):
                    break
                self.runs = None
                with self.subTest(then=then, steps=steps):
                    self.back() if then == "back" else self.go(then)
                    self.assertEqual((int(self.runs[-1]), None), (self.links()[0], self.links()[2]))
                    if then != "back":
                        self.assertEqual(self.runs, then)
                    self.start()
                    self.look()
            self.assertGreaterEqual(steps, 5)


class BodyGateway(NeverANewCoreWithAnEarlierGateway, unittest.TestCase):
    """In a body, whose units are simulated and whose files and links are real."""
    Refused, CAME_BACK, NEITHER = fleet_body.Failed, "restored", "down"

    def setUp(self):
        self.world()
        self.config, self.file = self.tmp / "gateway.toml", self.tmp / "g.service"
        for tag in (ONE, TWO, THREE):
            (self.tmp / "conv" / f"{tag}-conversation").mkdir(parents=True)
        self.spec = {"core_releases": str(self.cores), "gate_minutes": 0, "gateway_unit": "g", "search": [str(self.config), str(self.file)],
                     "console_state": str(self.tmp / "consoles"), "service_user": pwd.getpwuid(os.getuid()).pw_name}
        self.busy = self.mute = 0

        def steps(name):
            return lambda *a, real=getattr(fleet_body, name): self.step(lambda: real(*a))
        self.enterContext(mock.patch.multiple(
            fleet_body, REL_ROOT=self.gateways, CONV_ROOT=self.tmp / "conv", serving=lambda _: {"tag": self.runs, "exe": "x"},
            wait_quiet=lambda *_: {"nonterminal": self.busy}, candidate_checks=lambda *_: [], copy_journal=lambda *_: "x",
            daemon_reload=lambda _: self.step(self.reads) or [0], core_act=self.core_act, run=self.unit, load_spec=json.loads,
            **{name: steps(name) for name in ("exchange", "name_as", "go_to")},
            verify=lambda _, tag: (self.runs == tag, [{"check": "serves", "ok": self.runs == tag}])))
        self.enterContext(mock.patch.object(fleet_body.time, "sleep", lambda _: None))
        self.reset()

    def reset(self):
        self.left, self.bad, self.topics, self.runs = None, set(), {}, ONE
        for link in (self.cores / "current", *(self.gateways / name for name in ("current", "previous", "next", "serving"))):
            link.unlink(missing_ok=True)
        self.config.write_text(f'worker = "{self.gateways}/{ONE}/adapters/x"\n')
        self.file.write_text(f"[Service]\nExecStart={self.gateways}/{ONE}/daimon-gateway {self.config}\n")
        self.reads()

    def reads(self):
        self.loaded = self.file.read_text().split("ExecStart=")[1]

    def would_start(self):
        return Path(os.path.realpath(self.loaded.split("/daimon-gateway")[0])).name

    def unit(self, argv, **_):
        if argv[1] == "restart":
            self.step(self.start)
        if argv[1:4] == ["show", "-p", "MainPID"]:
            return subprocess.CompletedProcess(argv, self.mute, f"MainPID={int(bool(self.runs))}\n", "")
        shows = {"FragmentPath": str(self.file), "ExecStart": self.loaded} if argv[1] == "show" else {}
        return subprocess.CompletedProcess(argv, 0, shows.get(argv[3] if len(argv) > 3 else "", ""), "")

    def core_act(self, _, act, tag=None):
        if act == "lock":
            return self.of.alone().close()
        self.assertEqual(act, "under")
        try:
            with mock.patch.dict(os.environ, {self.of.LOCK_FD: str(fleet_body.HELD[-1])}):
                return core_release.under(self.cores, self.gateways, tag)
        except core_release.Refused as error:
            raise fleet_body.Failed(str(error)) from None

    def main(self, *act):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = fleet_body.main([act[0], json.dumps(self.spec), *act[1:]])
        self.said = json.loads(out.getvalue())
        if code:
            raise fleet_body.Failed(f"{self.said['outcome']}: {self.said.get('reason')}")

    def go(self, tag):
        self.main("serve", tag)

    def back(self):
        self.main("back")

    def edit(self, text):
        with open(self.config, "a") as out:
            out.write(f"{text}\n")

    def edited(self, text):
        self.assertIn(text, self.config.read_text())

    def test_what_is_refused_leaves_all_as_it_was(self):
        for how in ({"busy": 1}, {"runs": ONE}):
            for name, value in how.items():
                setattr(self, name, value)
            with mock.patch.object(fleet_body, "candidate_checks", lambda *_: [{"check": "preflight", "ok": False, "detail": "no"}]), \
                    self.assertRaisesRegex(fleet_body.Failed, "deferred_busy" if self.busy else "candidate checks failed"):
                self.go(TWO)
            self.assertEqual((self.runs, self.links()), (ONE, (1, None, None)))
            self.assertIn(f"/{ONE}/", self.config.read_text())
            self.busy = 0
        with self.assertRaisesRegex(fleet_body.Failed, "is not installed here"):
            self.go("gateway-2026.12.01.9")

    def test_what_somebody_writes_at_the_same_moment_stays(self):
        """SabioAstra 3.6: an edit after the last look at the file, and a label that has the tag in it."""
        text = 'worker = "{0}/{1}/adapters/x"\ncwd = "{2}/conv/{1}-conversation"\nlabel = "before-{3}-backup"\nother = "/old{0}/{3}/x"\nkey = {4}\n'
        self.config.write_text(text.format(self.gateways, ONE, self.tmp, ONE, 1))
        real, writes = fleet_body.exchange, iter((2, 3))

        def exchange(part, to):
            if to == self.config and (n := next(writes, None)):
                (self.tmp / "theirs").write_text(text.format(self.gateways, ONE, self.tmp, ONE, n))
                os.replace(self.tmp / "theirs", self.config)
            real(part, to)
        with mock.patch.object(fleet_body, "exchange", exchange):
            self.go(TWO)
        self.assertEqual(self.config.read_text(), text.format(self.gateways, "serving", self.tmp, ONE, 3))
        self.assertEqual(self.said["only_have_its_name"], [str(self.config)])
        self.assertEqual([p.name for p in self.tmp.glob(".fleet*")], [])
        was = self.config.stat().st_ino, self.file.stat().st_ino
        self.go(THREE)  # from here on nobody else's file is touched
        self.assertEqual((self.config.stat().st_ino, self.file.stat().st_ino), was)

    def test_one_that_is_not_known_to_be_down_is_waited_for(self):
        self.runs, self.busy, self.mute = None, 1, 1
        self.assertRaisesRegex(fleet_body.Failed, "deferred_busy", self.go, TWO)
        self.mute = 0
        self.go(TWO)

    def test_only_one_goes_on_and_it_is_seen(self):
        self.assertFalse(fleet_body.changing())
        with fleet_body.alone():
            self.assertTrue(fleet_body.changing())
            with self.assertRaisesRegex(fleet_body.Failed, "another change"):
                self.go(TWO)
        self.assertFalse(fleet_body.changing())

    def test_the_core_waits_for_the_gateway_that_worked(self):
        self.go(TWO)
        self.runs = ONE
        with self.assertRaisesRegex(fleet_body.Failed, "`gateway deploy` first"):
            self.main("core", "use", "core-bbbbbbbb")

    def test_a_body_with_no_core_is_asked_nothing_of_it(self):
        shutil.rmtree(self.cores)
        for spec in (self.spec, {k: v for k, v in self.spec.items() if k != "core_releases"}):
            self.spec = spec
            self.reset()
            with mock.patch.object(fleet_body, "core_act", self.fail), mock.patch.object(self, "look"):
                self.go(TWO)
                self.back()


class HostGateway(NeverANewCoreWithAnEarlierGateway, unittest.TestCase):
    """On this host, whose selector and probes are simulated and whose links are real."""
    Refused, CAME_BACK, NEITHER = (dd.Refused, core_release.Refused), "rolled back: it does not serve", "ROLLBACK SELECTION FAILED"

    def setUp(self):
        self.world()
        for tag in (ONE, TWO, THREE):
            (self.gateways / tag / "daimon-gateway").write_text(tag)
            (self.gateways / tag / "gateway.toml").touch()
            meta = json.loads((self.gateways / tag / "release.json").read_text())
            (self.gateways / tag / "release.json").write_text(json.dumps({**meta, "sha256": dd.sha256(self.gateways / tag / "daimon-gateway")}))
        self.cfg = {"releases": str(self.gateways), "repo": "x", "unit": "g", "journal_db": str(self.tmp / "journal"), "consoles": str(self.tmp / "consoles")}
        self.gateway = dd.Gateway(self.cfg, {"releases": str(self.cores)})
        self.gateway.dropin = self.tmp / "selector.conf"
        self.gateway.live = lambda: {"pid": 1, "exe": str(self.gateways / self.runs / "daimon-gateway"), "binary": str(self.gateways / self.runs / "daimon-gateway"), "profile": "p"}
        self.gateway.build = lambda tag: json.loads((self.gateways / tag / "release.json").read_text())
        self.gateway.preflight = self.gateway.ask_the_new = self.gateway.admission_resume = lambda *_: None
        self.gateway.admission_pause = lambda *_: "fence"
        self.gateway.selector_does, self.gateway.what_it_carries = self.selector_does, lambda _: None
        self.gateway.select_rollback = lambda release, sha, real=self.gateway.select_rollback: real(release, sha, sleep=lambda _: None)
        self.gateway.verify_serving = lambda release, *_: ("it does not serve" if release.name in self.bad else None, "verified")
        self.gateway.running = lambda real=self.gateway.running: real(sleep=lambda _: None)
        self.gateway.link = lambda *a, real=self.gateway.link: self.step(lambda: real(*a))
        self.gateway.go_to = lambda *a, real=self.gateway.go_to: self.step(lambda: real(*a))
        self.busy, self.ran, self.timers = [], [], []
        self.enterContext(mock.patch.multiple(
            dd, refuse_inside=lambda _: None, main_pid=lambda _: int(bool(self.runs)), proc_exe=lambda _: str(self.gateways / str(self.runs) / "daimon-gateway"),
            quiet_sample=lambda _, __, every=False: {"turns": self.busy.pop(0) if self.busy else None}, run=self.run_, paused_count=lambda _: 0,
            canary_probe=lambda *_: {}, account_switch_rehearsal=lambda _: {}, systemctl=lambda *a, **_: self.timers.append(a),
            prop=lambda unit, name: "" if name == "ExecStart" else str(int(bool(self.runs))) if name == "MainPID" else "enabled" if name == "UnitFileState" else "inactive" if name == "ActiveState" else unit.replace(".timer", ".service"),
            gc=lambda *_, **__: {}, log=lambda *_: None, drain=lambda *a, real=dd.drain: real(*a, sleep=lambda _: None)))
        self.enterContext(mock.patch.object(dd.time, "sleep", lambda _: None))
        self.enterContext(mock.patch.object(dd.subprocess, "Popen", lambda *_, **__: None))
        self.reset()

    def reset(self):
        self.left, self.bad, self.topics, self.runs = None, set(), {}, ONE
        for link in (self.cores / "current", *(self.gateways / name for name in ("current", "previous", "next"))):
            link.unlink(missing_ok=True)
        self.gateway.dropin.write_text(f"{self.gateways}/{ONE}/daimon-gateway")

    def run_(self, argv, **_):
        self.ran.append([str(a) for a in argv])
        if argv[3:4] in (["snapshot"], ["recover"]):
            Path(argv[-1]).touch()
        return subprocess.CompletedProcess(argv, 0, "", "")

    def selector_does(self, release, how, binary, *_):
        """select.py, in the two steps that last."""
        if {TWO, THREE} <= self.bad and binary.parent.name == TWO:
            return False
        self.assertEqual(how == "--roll", bool(self.runs) and binary.parent.name != self.runs)
        if how == "--roll":
            self.assertEqual(self.would_start(), self.runs)
        self.step(lambda: self.gateway.dropin.write_text(str(binary)))
        if self.runs != binary.parent.name:
            self.step(lambda: setattr(self, "runs", binary.parent.name))
        return True

    def go(self, tag):
        self.gateway.deploy(tag, 0, 0)

    def back(self):
        self.gateway.rollback(0)

    def would_start(self):
        return named[-1] if (named := re.findall(r"(gateway-[\d.]+)/", self.gateway.dropin.read_text())) else None

    edit = edited = lambda *_: None

    def test_at_rest_nothing_is_cut_however_long_it_takes(self):
        # read busy; twice calm; then a turn that comes in during the pause and does not end; again, and at rest
        self.busy = ["t", None, None, "t", None, None, None]
        self.cfg["paused_timers"] = ["opener.timer"]
        self.gateway.deploy(TWO, 0, 0, at_rest=True)
        self.assertEqual((self.runs, self.busy), (TWO, []))
        self.assertEqual(self.timers, [("stop", "opener.timer"), ("start", "opener.timer")] * 2)
        self.busy, self.ran = ["t"], []
        self.go(THREE)  # as always: after its time, a cut that is taken up again
        self.assertEqual((self.runs, [r[3] for r in self.ran if "cut_recovery.py" in str(r)]), (THREE, ["snapshot", "recover"]))

    def test_a_new_one_that_is_silent_goes_to_the_canary_at_once(self):
        for answers, asked in (([1, 1], 2), ([1, 0, 1, 0, 1, 1], 6)):
            left, now = list(answers), [0]
            with mock.patch.object(dd, "run", lambda argv, **_: subprocess.CompletedProcess(argv, left.pop(0), "", "")):
                dd.Gateway.ask_the_new(self.gateway, self.gateways / TWO, sleep=lambda s: now.__setitem__(0, now[0] + s), clock=lambda: now[0])
            self.assertEqual((left, now[0]), ([], 2 * asked))

    def test_one_that_is_not_known_to_be_down_is_not_touched(self):
        def no_answer(*_):
            raise dd.Refused("Failed to connect to bus")
        with mock.patch.object(dd, "prop", no_answer):
            self.assertRaisesRegex(dd.Refused, "connect to bus", self.go, TWO)
        self.assertEqual((self.runs, self.links(), self.timers), (ONE, (None, None, None), []))

    def test_down_needs_to_know_where_the_core_is(self):
        self.go(TWO)
        self.gateway.core = {}
        with self.assertRaisesRegex(dd.Refused, "is not known: .core. releases"):
            self.back()
        self.assertEqual(self.links(), (2, 1, None))
        self.gateway.core = {"none": True}
        self.back()

    def test_a_selector_that_outlives_whoever_asked_keeps_everybody_out(self):
        """SabioAstra 3.3: the parent is killed while its selector has not chosen yet."""
        selector, go = self.tmp / "selector.py", self.tmp / "go"
        selector.write_text(f"import pathlib, time\npathlib.Path({str(self.tmp / 'asked')!r}).touch()\n"
                            f"while pathlib.Path({str(self.tmp)!r}).exists() and not pathlib.Path({str(go)!r}).exists(): time.sleep(.02)\n")
        parent = POPEN([sys.executable, "-B", "-c", "import sys; sys.path.insert(0, sys.argv[1])\nimport pathlib, daimon_deploy as dd\n"
                                   "g = dd.Gateway({'releases': sys.argv[2], 'repo': 'x', 'unit': 'none-such-here', 'selector_override': sys.argv[3]})\n"
                                   "with dd.component_lock(g.releases, 'gateway', 'x'): g.select(pathlib.Path(sys.argv[2], sys.argv[4]), 'x')",
                                   str(Path(dd.__file__).parent), str(self.gateways), str(selector), ONE])
        try:
            while not (self.tmp / "asked").exists():
                self.assertIsNone(parent.poll())
            parent.kill()
            parent.wait()
            with self.assertRaisesRegex(dd.Refused, "is held"):
                self.go(TWO)
        finally:
            go.touch()
        for _ in range(500):
            with contextlib.suppress(dd.Refused):
                self.go(TWO)
                break
        self.assertEqual(self.runs, TWO)

    def test_what_a_timer_starts_waits_and_the_timer_is_never_left_stopped(self):
        states = ["activating", "active", "inactive"]
        with mock.patch.object(dd, "prop", lambda unit, name: "enabled" if name == "UnitFileState" else states.pop(0) if name == "ActiveState" else "o.service"), \
                self.assertRaises(Cut), dd.paused(["o.timer"], sleep=lambda _: None):
            self.assertEqual((states, self.timers), ([], [("stop", "o.timer")]))
            raise Cut
        self.assertEqual(self.timers[1:], [("start", "o.timer")])


class CoreRelease(unittest.TestCase):
    """Packed from this very commit with stand-ins for the programs, installed and used by its own daimon-release."""
    REPO = Path(__file__).resolve().parents[2]

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.home, self.releases = self.tmp / "home", self.tmp / "releases"
        self.home.mkdir()
        self.gateways = self.tmp / "gateways"
        (self.gateways / NEW).mkdir(parents=True)
        (self.gateways / NEW / "release.json").write_text(json.dumps({"commit": "a" * 40}))
        self.carries("bc")
        (self.gateways / "current").symlink_to(NEW)
        self.enterContext(mock.patch.dict(os.environ, {"HOME": str(self.home)}))

    def pack(self, letter, complete=True, repo=REPO, more="", private=()):
        commit, programs = letter * 40, self.tmp / f"bin-{letter}"
        programs.mkdir(exist_ok=True)
        for name in core_release.PROGRAMS:
            (programs / name).write_text(f"#!/bin/sh\necho '{{\"commit\": \"{commit}\"}}'\n{more}")
        out = self.tmp / f"{letter}.tgz"
        digest = core_release.pack(repo, "HEAD", programs, {"commit": commit, "complete": complete}, f"{letter}\n", out, 1, private)
        return core_release.name_of(commit), digest, out

    def carries(self, letters):
        (self.gateways / NEW / "holds").write_text("".join(f"{x * 8}\n" for x in letters))

    def by_hand(self, name, **files):
        """A release as the scripts of before left it: with its own seed/ and runtime/, which release.sha256 lists."""
        at = self.releases / name
        with open(at / core_release.SUMS, "a") as sums:
            for own in core_release.HOST_OWN:
                (at / own).unlink()
                (at / own).mkdir()
                (at / own / "a").write_text(files.get(own, own))
                sums.write(f"{core_release.sha256(at / own / 'a')}  {own}/a\n")
        for path, text in files.items():
            if path not in core_release.HOST_OWN:
                (at / "seed" / path).write_text(text)

    def topic(self, file, serves=True):
        entry = self.home / ".local/state/daimon-t1/entry.json"
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_text(json.dumps({"conversation": {}, "adapter": {"command": [f"{{release}}/{file}"]}}))
        if serves:
            (entry.parent / "core").mkdir(exist_ok=True)
            (entry.parent / "core/core.sqlite").touch()
            unit = self.home / ".config/systemd/user/daimon-t1.service"
            unit.parent.mkdir(parents=True, exist_ok=True)
            unit.touch()

    def test_there_and_back_leaves_nothing_but_releases(self):
        one, two = self.pack("a"), self.pack("b")
        self.assertEqual(self.pack("a"), one)  # the same bytes again
        self.assertEqual(core_release.install(self.releases, self.gateways, *one)["installed"], "new")
        self.assertIsNone(core_release.serving(self.releases))
        self.assertIsNone(core_release.use(self.releases, self.gateways, one[0])["before"])
        self.assertEqual(core_release.install(self.releases, self.gateways, *one)["installed"], "already")
        core_release.install(self.releases, self.gateways, *two)
        self.assertEqual(core_release.serving(self.releases), one[0])
        self.assertEqual(core_release.use(self.releases, self.gateways, two[0])["before"], one[0])
        self.assertEqual(core_release.use(self.releases, self.gateways, one[0])["used"], "new")
        out = core_release.use(self.releases, self.gateways, "none")
        self.assertEqual((out["name"], out["used"], out["before"]), (None, "new", one[0]))
        self.assertEqual(core_release.use(self.releases, self.gateways, "none")["used"], "already")
        self.assertEqual(core_release.status(self.releases), {"serving": None, "installed": [one[0], two[0]], "runs": {}})
        self.assertEqual(list(self.home.rglob("*")), [])

    def test_the_core_does_not_go_up_past_the_gateway(self):
        one, two = self.pack("a"), self.pack("b")
        self.carries("")
        self.assertIsNone(core_release.install(self.releases, self.gateways, *one)["waits"])
        self.assertIn("of before core-bbbbbbbb", core_release.install(self.releases, self.gateways, *two)["waits"])  # it comes in all the same
        core_release.use(self.releases, self.gateways, one[0])
        self.carries("b")
        core_release.ready(self.releases, two[0])
        shutil.copytree(self.gateways / NEW, self.gateways / OLD)
        (self.gateways / OLD / "holds").unlink()
        (self.gateways / "next").write_text(f"{OLD}\n")  # the Gateway goes down: a `use` that was asked before, and comes late, does nothing
        by_hand = subprocess.run([str(core_release.TOPIC / "daimon-release"), "use", two[0]], capture_output=True, text=True,
                                 env={**os.environ, "DAIMON_CORE_RELEASES": str(self.releases), "PYTHONDONTWRITEBYTECODE": "1"})
        self.assertIn(f"{OLD}, which can still be started here, is of before", by_hand.stdout + by_hand.stderr)
        self.assertTrue(by_hand.returncode)
        self.assertEqual(core_release.serving(self.releases), one[0])
        self.assertEqual(core_release.under(self.releases, self.gateways, OLD), {"under": OLD})
        (self.gateways / "next").unlink()
        core_release.use(self.releases, self.gateways, two[0])
        self.assertRaisesRegex(core_release.Refused, "of before what is here", core_release.under, self.releases, self.gateways, OLD)
        (self.gateways / "current").unlink()
        self.assertRaisesRegex(core_release.Refused, "no Gateway is known to work", core_release.ready, self.releases, one[0])

    def test_one_choice_at_a_time_also_when_who_asked_has_ended(self):
        core_release.install(self.releases, self.gateways, *self.pack("a"))
        with open(self.releases / "use.lock", "a") as lock:  # of a release from before
            fcntl.flock(lock, fcntl.LOCK_EX)
            for act in (lambda: core_release.under(self.releases, self.gateways, NEW), lambda: core_release.use(self.releases, self.gateways, "core-aaaaaaaa")):
                self.assertRaisesRegex(core_release.Busy, "goes on", act)
        with core_release.choosing(self.releases) as lock:  # within it, and with a child that lives longer
            core_release.under(self.releases, self.gateways, NEW)
            child = subprocess.Popen([sys.executable, "-c", "input()"], stdin=subprocess.PIPE, pass_fds=(lock,))
        self.assertRaises(core_release.Busy, core_release.use, self.releases, self.gateways, "core-aaaaaaaa")
        child.communicate(b"\n")
        core_release.use(self.releases, self.gateways, "core-aaaaaaaa")
        with mock.patch.dict(os.environ, {"DAIMON_CORE_LOCK_FD": "0"}):  # what was given is another file
            self.assertRaises(core_release.Refused, core_release.use, self.releases, self.gateways, "none")

    @contextlib.contextmanager
    def topic_is(self, state, running, **record):
        """The Topic t1 with this record, whose unit is in STATE and whose entry says that it runs RUNNING."""
        (self.home / ".local/state/daimon-t1/release.json").write_text(json.dumps(record))
        real, told = core_release.topics_of, subprocess.CompletedProcess([], 0, json.dumps({"topics": [{"topic": "t1", "running": running}]}), "")

        def topics_of(*args):
            of = real(*args)
            of.state = lambda _: state
            return of
        with mock.patch.multiple(core_release, topics_of=topics_of, _release=lambda *_, **__: told):
            yield

    def test_the_selector_of_a_release_from_before_the_rule_changes_nothing(self):
        """SabioAstra 3.4: it asks nothing of the Gateway. Once an act of now was here it cannot begin."""
        for x in "ab":
            core_release.install(self.releases, self.gateways, *self.pack(x))
        self.carries("")
        old = self.tmp / "old"
        old.mkdir()
        program = (core_release.TOPIC / "daimon-release").read_text()
        now = program[program.index("    try:\n        lock = releases.alone()"):program.index("    if release == 'none':")]
        (old / "daimon-release").write_text(program.replace(now, "    lock = open(releases.RELEASES / 'use.lock', 'a')\n    fcntl.flock(lock, fcntl.LOCK_EX)\n")
                                            .replace(" or releases.past_the_gateway(release)", ""))
        shutil.copy(core_release.TOPIC / "releases.py", old)

        def by_hand(name):
            done = subprocess.run([sys.executable, "-B", str(old / "daimon-release"), "use", name], capture_output=True, text=True,
                                  env={**os.environ, "DAIMON_CORE_RELEASES": str(self.releases)})
            return done.returncode, core_release.serving(self.releases)
        self.assertEqual(by_hand("core-bbbbbbbb"), (0, "core-bbbbbbbb"))  # the finding
        (self.releases / "current").unlink()
        core_release.use(self.releases, self.gateways, "core-aaaaaaaa")
        self.assertEqual(by_hand("core-bbbbbbbb"), (1, "core-aaaaaaaa"))
        # The way forward from there, with no program of `current`: it is where the lock was, from the same moment, and has the rule.
        place = self.releases / "use.lock"
        (old / "daimon-release").write_bytes((place / "scripts/topic/daimon-release").read_bytes())
        self.assertEqual(by_hand("core-bbbbbbbb"), (1, "core-aaaaaaaa"))
        self.carries("b")
        self.assertEqual(by_hand("core-bbbbbbbb"), (0, "core-bbbbbbbb"))
        for left in ("other words", None):  # the two commands leave their own there, also after a cut
            (place / "scripts/topic/daimon-release").write_text(left) if left else shutil.rmtree(place / "scripts")
            (place / ".scripts.new").mkdir()
            core_release.use(self.releases, self.gateways, "core-aaaaaaaa")
            self.assertEqual((place / "scripts/topic/daimon-release").read_bytes(), (core_release.TOPIC / "daimon-release").read_bytes())
            self.assertEqual(sorted(p.name for p in place.iterdir()), ["held", "scripts"])

    def test_a_topic_counts_for_all_that_it_could_run(self):
        """SabioAstra 3.2: one that runs the earlier core, which is only being tried there, can go back to the later one by itself."""
        a, b, unknown = "core-aaaaaaaa", "core-bbbbbbbb", core_release.UNKNOWN
        for x in "ab":
            core_release.install(self.releases, self.gateways, *self.pack(x))
        core_release.use(self.releases, self.gateways, a)
        self.topic("bin/daimon-claude-adapter")
        (self.gateways / OLD).mkdir()
        (self.gateways / OLD / "release.json").write_text(json.dumps({"commit": "a" * 40}))
        start = self.releases / a / "scripts/topic/start-topic"
        text = start.read_text().replace("past_the_gateway", "x")
        trying = {"release": a, "since": 1, "tries": 3}
        for state, running, record, asks, more in (
                ("up", b, {"opened": b, "ran": b}, True, {b}), ("up", a, {"opened": b, "ran": a, "trying": trying}, True, {b}), ("up", a, {"opened": a, "ran": a}, True, set()),
                ("up", None, {"opened": a}, True, {unknown}), ("between", a, {"opened": a}, True, set()), ("between", None, {"opened": a}, True, {unknown}),
                ("down", None, {"opened": b}, True, set()), ("down", None, {"opened": b}, False, {b}), ("down", None, {"opened": a, "ran": b}, False, {b}),
                ("down", None, {"opened": a}, False, set())):
            start.write_text(f"{text}# past_the_gateway\n" if asks else text)
            with self.subTest(state=state, running=running, record=record, asks=asks), self.topic_is(state, running, **record):
                self.assertEqual(set(core_release.runs(self.releases)) - {a}, more)
                if more:
                    self.assertRaisesRegex(core_release.Refused, "Topics .t1.", core_release.under, self.releases, self.gateways, OLD)
                else:
                    core_release.under(self.releases, self.gateways, OLD)
        start.write_text(f"{text}# past_the_gateway\n")
        with self.topic_is("down", None, opened=a):  # one whose unit names a release starts that one, whatever `current` asks
            (self.home / ".config/systemd/user/daimon-t1.service").write_text(f"ExecStart={self.releases}/{b}/bin/daimon-entry")
            self.assertRaisesRegex(core_release.Refused, "Topics .t1.", core_release.under, self.releases, self.gateways, OLD)
        with self.topic_is("up", None, ran=b), self.assertRaisesRegex(core_release.Refused, "Topics .t1."):  # it opens there for the first time, now
            core_release.under(self.releases, self.gateways, OLD)
        with self.topic_is("up", None), mock.patch.object(core_release, "_release", lambda *_, **__: subprocess.CompletedProcess([], 1, "", "no")), \
                self.assertRaisesRegex(core_release.Refused, "is not known: no"):
            core_release.runs(self.releases)

    def test_what_appears_meanwhile_is_kept(self):
        one, two = self.pack("a"), self.pack("b")
        core_release.install(self.releases, self.gateways, *one)
        core_release.install(self.releases, self.gateways, *two)
        self.by_hand(one[0], only_here="of the release before")
        self.by_hand(two[0])
        (self.releases / "current").symlink_to(two[0])
        real, there = shutil.copy2, self.releases / "own/seed/only_here"

        def copy(of, to):
            real(of, to)
            if Path(of).name == "only_here":  # after it was seen that it is missing, and before it is put there
                there.write_text("of a person")
        with mock.patch.object(core_release.shutil, "copy2", copy):
            core_release.share(self.releases)
        self.assertEqual(there.read_text(), "of a person")
        self.assertEqual((self.releases / one[0] / "seed/only_here").read_text(), "of a person")
        self.assertEqual((self.releases / "own/before" / one[0] / "seed/only_here").read_text(), "of the release before")
        self.assertEqual(list((self.releases / "own").glob(".*")), [])

    def test_none_does_not_leave_a_topic_without_its_release(self):
        name = self.pack("a")[0]
        core_release.install(self.releases, self.gateways, *self.pack("a"))
        core_release.use(self.releases, self.gateways, name)
        self.topic("bin/daimon-claude-adapter")
        for act in (core_release.ready, lambda releases, to: core_release.use(releases, self.gateways, to)):
            with self.assertRaisesRegex(core_release.Refused, "t1 would have no release"):
                act(self.releases, "none")
        self.assertEqual(core_release.serving(self.releases), name)

    def test_what_is_of_the_body_is_one_in_every_release(self):
        one, two, three = (self.pack(x) for x in "abc")
        core_release.install(self.releases, self.gateways, *one)
        core_release.install(self.releases, self.gateways, *two)
        self.by_hand(one[0], seed="older", only_here="x")
        self.by_hand(two[0], seed="now")
        (self.releases / "current").symlink_to(two[0])
        out = core_release.install(self.releases, self.gateways, *three)
        self.assertEqual(out["own_moved"], [f"{two[0]}/runtime", f"{one[0]}/runtime", f"{two[0]}/seed", f"{one[0]}/seed"])
        self.assertEqual((self.releases / "own/before" / one[0] / "seed/a").read_text(), "older")
        (self.releases / one[0] / "seed/a").write_text("edited")
        (self.releases / two[0] / "seed/new").write_text("new")
        self.assertEqual(core_release.install(self.releases, self.gateways, *three)["own_moved"], [])
        for name in (one[0], two[0], three[0]):
            at = self.releases / name
            self.assertEqual([(at / f).read_text() for f in ("seed/a", "seed/new", "seed/only_here", "runtime/a")], ["edited", "new", "x", "runtime"])
            self.assertEqual(core_release.use(self.releases, self.gateways, name)["name"], name)  # whole for daimon-release too
        shutil.copytree(self.releases / "own/seed", at / "its")
        (at / "seed").unlink()
        (at / "its").rename(at / "seed")
        with self.assertRaisesRegex(core_release.Refused, "not the one of this body"):
            core_release.check(at, three[0])

    def test_the_first_move_cut_at_any_step_leaves_every_release_with_its_files(self):
        one, two = self.pack("a"), self.pack("b")
        core_release.install(self.releases, self.gateways, *one)
        core_release.install(self.releases, self.gateways, *two)
        (self.releases / "current").symlink_to(two[0])
        real, cuts = core_release._exchange, 0
        for cut in range(10):
            shutil.rmtree(self.releases / "own")
            for name in (one[0], two[0]):
                for own in core_release.HOST_OWN:
                    if not (self.releases / name / own).is_symlink():
                        shutil.rmtree(self.releases / name / own)
                        (self.releases / name / own).symlink_to("x")
            self.by_hand(one[0], only_here="x")
            self.by_hand(two[0])
            left = [cut // 2]

            def exchange(a, b):
                if left[0] == 0 and cut % 2:
                    raise Cut
                real(a, b)
                left[0] -= 1
                if left[0] < 0:
                    raise Cut
            try:
                with mock.patch.object(core_release, "_exchange", exchange):
                    core_release.share(self.releases)
            except Cut:
                cuts += 1
            for name in (one[0], two[0]):
                self.assertEqual([(self.releases / name / own / "a").read_text() for own in core_release.HOST_OWN], ["runtime", "seed"], cut)
            core_release.share(self.releases)
            for name in (one[0], two[0]):
                core_release.check(self.releases / name, name)
                self.assertEqual((self.releases / name / "seed/only_here").read_text(), "x")
        self.assertGreater(cuts, 5)

    def test_what_a_topic_names_is_looked_for_when_it_is_chosen_both_ways(self):
        one, two = self.pack("a"), self.pack("b")
        core_release.install(self.releases, self.gateways, *one)
        core_release.use(self.releases, self.gateways, one[0])
        self.topic("seed/t1.md", serves=False)
        self.assertIn("it lacks seed/t1.md, which t1 names", core_release.install(self.releases, self.gateways, *two)["waits"])
        for act in (core_release.ready, lambda releases, to: core_release.use(releases, self.gateways, to)):
            self.assertRaises(core_release.Refused, act, self.releases, two[0])
        self.assertEqual(core_release.serving(self.releases), one[0])
        (self.releases / "own/seed/t1.md").write_text("x")
        self.assertEqual(core_release.install(self.releases, self.gateways, *two)["waits"], None)
        core_release.use(self.releases, self.gateways, two[0])
        (self.releases / "own/seed/t1.md").unlink()
        self.assertRaises(core_release.Refused, core_release.use, self.releases, self.gateways, one[0])

    def test_what_is_not_whole_or_not_accepted_does_not_come_in(self):
        name, digest, archive = self.pack("a")
        cut = self.tmp / "cut.tgz"
        cut.write_bytes(archive.read_bytes()[:5000])
        for wrong in ((name, digest, cut), (name, core_release.sha256(cut), cut), ("core-bbbbbbbb", digest, archive), self.pack("c", complete=False)):
            with self.assertRaises(core_release.Refused, msg=wrong):
                core_release.install(self.releases, self.gateways, *wrong)
        core_release.install(self.releases, self.gateways, name, digest, archive)
        with open(self.releases / name / "scripts/topic/releases.py", "a") as out:
            out.write("#")
        with self.assertRaisesRegex(core_release.Refused, "not whole: scripts/topic/releases.py"):
            core_release.install(self.releases, self.gateways, name, digest, archive)
        self.assertEqual([p.name for p in self.releases.glob("core-*") if p.is_dir()], [name])

    def test_root_installs_nothing(self):
        with mock.patch.object(os, "geteuid", return_value=0):
            for act in (lambda: core_release.install(self.releases, self.gateways, *self.pack("a")), lambda: core_release.use(self.releases, self.gateways, "core-aaaaaaaa")):
                self.assertRaisesRegex(core_release.Refused, "not by root", act)
        self.assertFalse(self.releases.exists())

    def test_the_package_has_what_the_commit_has(self):
        def git(*args):
            subprocess.run(["git", "-C", str(repo), "-c", "user.name=x", "-c", "user.email=x", *args], check=True, capture_output=True)
        repo = self.tmp / "repo"
        for path in (core_release.LISTED, *(of for of, _ in core_release.tree_files(self.REPO, "HEAD").values())):
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(self.REPO / path, repo / path)
        (repo / ".gitignore").write_text(".env\n")
        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "x")
        before = self.pack("a", repo=repo)[1]
        (repo / "adapters/claude/identity-first/.env").write_text("MARK")
        (repo / "scripts/topic/releases.py").write_text("not of the commit")
        name, digest, out = self.pack("a", repo=repo)
        self.assertEqual(digest, before)
        with tarfile.open(out) as archive:
            self.assertFalse([n for n in archive.getnames() if ".env" in n])
        with self.assertRaisesRegex(core_release.Refused, "/home/builder in it"):
            self.pack("a", repo=repo, more="# /home/builder/.cargo/registry", private=["/home/builder"])


class Holds(unittest.TestCase):
    """SabioAstra 3.4: two releases of the Gateway from before `holds`, each with the core of its commit, on this host and in a body."""

    def test_what_an_installed_release_carries_comes_from_git(self):
        tmp = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        repo, releases, body, cores = (tmp / n for n in ("repo", "releases", "body", "cores"))
        for folder in (repo, releases, body, cores):
            folder.mkdir()

        def git(*args):
            return subprocess.run(["git", "-C", str(repo), "-c", "user.name=x", "-c", "user.email=x", *args], check=True, capture_output=True, text=True).stdout.strip()
        git("init", "-qb", "master")
        git("remote", "add", "origin", str(repo))
        names = []
        for tag in (OLD, NEW):
            git("commit", "-q", "--allow-empty", "-m", tag)
            git("tag", tag)
            commit = git("rev-parse", "HEAD")
            names.append(f"core-{commit[:8]}")
            for at in (releases / tag, body / tag):
                at.mkdir()
                (at / "daimon-gateway").write_text(tag)
                (at / "release.json").write_text(json.dumps({"tag": tag, "commit": commit, "sha256": dd.sha256(at / "daimon-gateway")}))
        (cores / "gateway").symlink_to(releases)
        dd.set_link(releases, "current", releases / NEW)
        of = core_release.topics_of(core_release.TOPIC / "releases.py", cores)
        self.assertEqual((of.carried(releases / NEW), of.carried(releases / OLD)), ({names[1]}, {names[0]}))
        self.assertIsNotNone(of.past_the_gateway(names[0]))  # the first step down was refused
        gateway = dd.Gateway({"releases": str(releases), "repo": str(repo)})
        gateway.build(NEW)  # what `gateway build` and `deploy` do with one that is installed
        self.assertIsNone(of.past_the_gateway(names[0]))
        self.assertEqual((of.carried(releases / NEW), gateway.what_it_carries("gateway-2026.01.01.1")), (set(names), None))
        # In a body: what the host sends, for those that count there.
        sent = {}

        def ask(_, act, tag, path):
            with mock.patch.object(fleet_body, "REL_ROOT", body):
                return fleet_body.holds(tag, path)
        fleet_ = fleet.Fleet({"bodies": [{"name": "eko"}], "state_dir": str(tmp / "state")}, releases, holds=gateway.what_it_carries)

        def send(_, folder, data):
            (path := tmp / folder).write_bytes(data)
            sent[folder] = data
            return str(path)
        with mock.patch.multiple(fleet_, ask=ask, send=send):
            fleet_.tell_what_it_carries({"name": "eko"}, {"tag": NEW, "worked": NEW, "back": OLD, "unheld": [OLD, NEW, "gateway-2026.01.01.1"]})
            self.assertEqual((of.carried(body / NEW), of.carried(body / OLD), len(sent)), (set(names), {names[0]}, 2))
            (tmp / "wrong").write_text("abcdefab\n")
            self.assertRaisesRegex(fleet_body.Failed, "is not what", ask, None, None, NEW, str(tmp / "wrong"))
        # A release whose commit is not that of its tag is not told anything.
        (releases / OLD / "holds").unlink()
        (releases / OLD / "release.json").write_text(json.dumps({"commit": "f" * 40}))
        self.assertRaisesRegex(dd.Refused, "its tag is of", gateway.holds, OLD)


class CoreBuild(unittest.TestCase):
    def test_a_build_has_the_toolchain_of_the_tree_and_waits_for_room(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "1.95.0"\n')
            codes, says = [75, 75, 0], "rustc 1.95.0 (x)"

            def ran(argv, **_):
                return subprocess.CompletedProcess(argv, 0 if argv[0] == "rustc" else codes.pop(0), says, "")
            with mock.patch.object(dd, "run", ran), mock.patch.object(dd.time, "sleep", lambda _: None):
                self.assertEqual((dd.cargo_build(["cargo", "build"], tmp, {}), codes), (says, []))
                codes = [101]
                self.assertRaisesRegex(dd.Refused, "failed .101.", dd.cargo_build, ["cargo", "build"], tmp, {})
                says = "rustc 1.95.1 (x)"
                self.assertRaisesRegex(dd.Refused, "is built with rustc 1.95.0", dd.cargo_build, ["cargo", "build"], tmp, {})

    def test_the_conditions_of_the_request_come_before_a_package_that_is_there(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, packages = Path(tmp) / "repo", Path(tmp) / "packages"
            repo.mkdir()
            packages.mkdir()

            def git(*args):
                return subprocess.run(["git", "-C", str(repo), "-c", "user.name=x", "-c", "user.email=x", *args], check=True, capture_output=True,
                                      text=True).stdout.strip()
            git("init", "-qb", "master")
            git("remote", "add", "origin", str(repo))
            commits = []
            for text in "ab":
                (repo / "f").write_text(text)
                git("add", ".")
                git("commit", "-qm", text)
                commits.append(git("rev-parse", "HEAD"))
            core = dd.Core({"releases": f"{tmp}/releases", "packages": str(packages)}, {"repo": str(repo), "releases": f"{tmp}/gateways"})
            for commit in commits:
                name = core_release.name_of(commit)
                (packages / f"{name}.tgz").write_bytes(b"x")
                (packages / f"{name}.json").write_text(json.dumps({"commit": commit, "sha256": core_release.sha256(packages / f"{name}.tgz")}))
            self.assertEqual(core.build(commits[1])["commit"], commits[1])
            self.assertEqual(core.build(commits[1], reviewed=commits[1])["commit"], commits[1])
            for reviewed, why in (("f" * 40, "does not hold the reviewed"), (commits[0], "is not the tree that was reviewed")):
                with self.assertRaisesRegex(dd.Refused, why):
                    core.build(commits[1], reviewed=reviewed)
            with mock.patch.object(core, "served", lambda: commits[1]), self.assertRaisesRegex(dd.Refused, "does not hold what serves"):
                core.build(commits[0])


if __name__ == "__main__":
    unittest.main()
