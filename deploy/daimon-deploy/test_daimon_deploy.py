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
    (release / "scripts/topic").mkdir()
    (release / fleet_body.RULE).write_text("1\n")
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
        for now, is_in, severity in (({"tag": OLD, "cut": NEW}, "cut", "error"), ({"tag": None}, "down", "critical"),
                                     ({"tag": OLD, "cut": NEW, "changing": True}, "changing", None), ({"tag": OLD}, "behind", None)):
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
                    self.assertEqual((Path(argv[-1]).read_text(), Path(argv[-1]).is_relative_to(tmp)),  # a copy that names it, apart
                                     (f"/opt/daimon-gateway/releases/{OLD}/x /opt/daimon-gateway/releases/{NEW}/y {OLD}", False))
                    code = answers.pop(0) if "--check-profile" in [str(a) for a in argv] else 0
                    return subprocess.CompletedProcess(argv, code, "", unverified if code else "")
                with mock.patch.object(fleet_body, "run", fake), mock.patch.object(fleet_body, "as_user", lambda _, argv: argv), \
                        mock.patch.object(os, "chown"):
                    checks = fleet_body.candidate_checks(spec, NEW, sleep=pauses.append)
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

    def test_a_failed_rollback_leaves_links_naming_what_serves(self):
        with tempfile.TemporaryDirectory() as tmp:
            releases = Path(tmp)
            candidate, rollback = releases / "gateway-2", releases / "gateway-1"
            for release in (candidate, rollback):
                release.mkdir()
                (release / "daimon-gateway").write_text("")
            dd.set_link(releases, "current", rollback)
            gateway = dd.Gateway({"releases": tmp, "repo": tmp, "unit": "gateway.service"})
            saved = dd.main_pid, dd.proc_exe
            dd.main_pid = lambda unit: 42
            dd.proc_exe = lambda pid: os.path.realpath(candidate / "daimon-gateway")
            try:
                serving = gateway.rollback_failed(candidate, rollback)
            finally:
                dd.main_pid, dd.proc_exe = saved
            self.assertEqual(serving, os.path.realpath(candidate / "daimon-gateway"))
            self.assertEqual(dd.link_target(releases, "current"), candidate)
            self.assertEqual(dd.link_target(releases, "previous"), rollback)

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
            gateway = dd.Gateway({"releases": str(releases), "repo": tmp, "unit": "gateway.service"})
            gateway.live = lambda: {"exe": str(serving / "daimon-gateway")}
            gateway.select_rollback = lambda release, sha: at.selected.append(Path(release).name)  # None: it failed

            def rollback(**how):
                """What it said, and whether it had begun to go back."""
                before = len(at.selected)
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
        packages = self.tmp / "packages"
        packages.mkdir()
        (packages / "core-cccccccc.tgz").write_bytes(b"the core")
        (packages / "core-cccccccc.json").write_text(json.dumps({"name": "core-cccccccc", "commit": "c" * 40, "sha256": "d" * 64}))
        self.cfg = {"gateway": {"releases": str(self.tmp / "releases"), "repo": "x"}, "core": {"packages": str(packages)},
                    "fleet": {"bodies": [{"name": "eko"}, {"name": "oliva", "hold": "its own change"}], "state_dir": str(self.tmp / "state")}}

    def main(self, *argv):
        """(exit code, what was printed) of the whole command."""
        out, tagged = io.StringIO(), dd.tagged
        with mock.patch.object(fleet.Route, "__call__", lambda _, *a, **k: self.bodies(*a, **k)), mock.patch.object(dd, "load_config", lambda: self.cfg), \
                mock.patch.object(dd, "tagged", lambda _, value: value[0] * 40 if value else tagged(_, value)), contextlib.redirect_stdout(out):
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
                            (("use", "--commit", "c"), ("use", "core-cccccccc")), (("use", "--none"), ("use", "none")), (("status",), ("status",))):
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
                     "gateway deploy --tag gateway-2026.12.13.5 --body eko", "gateway deploy --body eko", "gateway status --body eko", "core use --body eko",
                     "core use --commit c --none --body eko", "core install --commit a --body eko", "core use --none --body eko --dry-run",
                     "core install --commit c", "core use --none", "core build"):  # and of this host the tool installs no core
            self.assertEqual(self.main(*argv.split())[0], dd.EXIT_PRECONDITION, argv)
        with open(self.tmp / "releases/history.jsonl", "a") as out:
            out.write(json.dumps({"tag": NEW, "outcome": "serving", "canary": "failed"}) + "\n")
        self.assertIn("canary", self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")[1])
        self.assertEqual(self.bodies.asked, [])
        self.assertEqual(self.main("gateway", "deploy", "--tag", NEW, "--body", "oliva", "--force")[0], 0)

    def test_nothing_is_sent_to_a_body_that_refuses_nor_of_a_release_without_the_mark(self):
        self.bodies.now["eko"]["refuses"] = ["core-11111111 has no readable mark"]
        for argv in (("gateway", "deploy", "--tag", NEW), ("gateway", "rollback"), ("core", "install", "--commit", "c")):
            code, said = self.main(*argv, "--body", "eko")
            self.assertEqual(code, dd.EXIT_PRECONDITION)
            self.assertIn("eko: core-11111111 has no readable mark; nothing changed", said)
        del self.bodies.now["eko"]["refuses"]
        (self.tmp / "releases" / NEW / fleet_body.RULE).unlink()
        self.assertIn("has no readable mark", self.main("gateway", "deploy", "--tag", NEW, "--body", "eko")[1])
        self.assertEqual(self.bodies.asked, [])

    def test_a_dry_run_changes_nothing(self):
        def there():
            return {str(p): p.lstat().st_mtime_ns for p in self.tmp.rglob("*")}
        before = there()
        for act in (("deploy", "--tag", NEW), ("rollback",)):
            code, out = self.main("gateway", *act, "--body", "eko", "--dry-run")
            self.assertEqual((code, out["from"], out["to"]), (0, OLD, NEW if act[1:] else None))
        self.assertEqual((there(), self.bodies.asked), (before, []))

    def test_the_timer_says_with_its_code_that_a_body_needs_somebody(self):
        for now, code in (({"tag": OLD}, 0), ({"tag": OLD, "cut": NEW}, dd.EXIT_BODY), ({"tag": None}, dd.EXIT_BODY)):
            self.bodies.now["eko"] = now
            self.assertEqual(self.main("fleet", "check")[0], code)
        self.assertEqual(self.bodies.asked, [])


class Cut(BaseException):
    """The process, or the machine, ends here."""


ONE, TWO, THREE = (f"gateway-2026.12.01.{n}" for n in (1, 2, 3))


class BodyGateway(unittest.TestCase):
    """A body whose units are simulated and whose files and links are real: three releases of the Gateway, each with the core of its commit and of those
    before. At every link that is written, before and after it: no core serves that the Gateway does not carry, and none that it does not carry could be
    chosen; of the Gateway that runs, and of the one that would start if that fell then."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.gateways, self.cores, self.config, self.file = (self.tmp / n for n in ("rel", "cores", "gateway.toml", "g.service"))
        for n, tag in enumerate((ONE, TWO, THREE)):
            self.mark(self.gateways / tag)
            (self.gateways / tag / "release.json").write_text(json.dumps({"tag": tag, "commit": "abc"[n] * 40}))
            (self.gateways / tag / "holds").write_text("".join(f"{c * 8}\n" for c in "abc"[:n + 1]))
            (self.tmp / "conv" / f"{tag}-conversation").mkdir(parents=True)
        for letter in "abc":
            self.mark(self.cores / f"core-{letter * 8}")
        (self.cores / "gateway").symlink_to(self.gateways)
        (self.cores / "use.lock").touch()
        self.of = core_release.topics_of(self.cores)
        self.spec = {"core_releases": str(self.cores), "gate_minutes": 0, "gateway_unit": "g", "search": [str(self.config), str(self.file)], "journal_db": "x",
                     "backups": "x", "home": str(self.tmp), "console_state": str(self.tmp / "consoles"), "service_user": pwd.getpwuid(os.getuid()).pw_name}
        self.busy = self.mute = 0

        def steps(name):
            return lambda *a, real=getattr(fleet_body, name): self.step(lambda: real(*a))
        self.enterContext(mock.patch.object(core_release, "runs", lambda _: {**({now: []} if (now := self.core()) else {}), **self.topics}))
        self.enterContext(mock.patch.multiple(
            fleet_body, REL_ROOT=self.gateways, CONV_ROOT=self.tmp / "conv", RELEASE_REF=re.compile(re.escape(str(self.gateways)) + r"/(gateway-[0-9.]+?)(?=/)"),
            serving=lambda _: {"tag": self.runs, "exe": "x" if self.runs else ""}, wait_quiet=lambda *_: {"nonterminal": self.busy},
            candidate_checks=lambda *_: [], copy_journal=lambda *_: "x", core_act=self.core_act, run=self.unit,
            **{name: steps(name) for name in ("set_link", "name_as")},
            verify=lambda _, tag: (self.runs == tag, [{"check": "serves", "ok": self.runs == tag}])))
        self.enterContext(mock.patch.object(fleet_body.time, "sleep", lambda _: None))
        self.reset()

    @staticmethod
    def mark(release):
        (release / "scripts/topic").mkdir(parents=True)
        (release / fleet_body.RULE).write_text("1\n")

    def reset(self, first=False):
        """ONE serves and worked; or, with FIRST, nothing of the installer worked here yet, and there is no core."""
        self.left, self.bad, self.topics, self.runs = None, set(), {}, ONE
        for link in (self.cores / "current", *(self.gateways / name for name in ("current", "previous", "lowest", "serving"))):
            link.unlink(missing_ok=True)
        for name in ("serving",) if first else ("serving", "current", "lowest"):
            (self.gateways / name).symlink_to(ONE)
        if first and self.cores.exists():
            shutil.rmtree(self.cores)
        (self.tmp / "conv/serving-conversation").unlink(missing_ok=True)
        (self.tmp / "conv/serving-conversation").symlink_to(f"{ONE}-conversation")
        self.config.write_text(f'worker = "{self.gateways}/serving/adapters/x"\nlabel = "{ONE}"\n')
        self.file.write_text(f"[Service]\nExecStart={self.gateways}/serving/daimon-gateway {self.config}\n")
        self.loaded = self.file.read_text().split("ExecStart=")[1]

    def core(self):
        return core_release.serving(self.cores)

    def use(self, letter):
        """`daimon-release use`, with its rule. Whether it was let."""
        name = f"core-{letter * 8}"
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
        if not self.cores.exists():
            return
        for gateway in filter(None, {self.runs, self.would_start()}):
            carries = [f"core-{c}" for c in (self.gateways / gateway / "holds").read_text().split()]
            for name in (self.core(), *self.topics):
                self.assertTrue(name is None or name in carries, f"{name} with {gateway}")
            for letter in "abc":
                if not self.of.past_the_gateway(f"core-{letter * 8}"):
                    self.assertIn(f"core-{letter * 8}", carries, f"it could be chosen with {gateway}")

    def would_start(self):
        return Path(os.path.realpath(self.loaded.split("/daimon-gateway")[0])).name

    def start(self):
        """The unit falls, or the machine starts again."""
        self.runs = None if (tag := self.would_start()) in self.bad else tag

    def unit(self, argv, **_):
        if argv[1] == "restart":
            self.step(self.start)
        if argv[1:4] == ["show", "-p", "MainPID"]:
            return subprocess.CompletedProcess(argv, self.mute, f"MainPID={int(bool(self.runs))}\n", "")
        return subprocess.CompletedProcess(argv, 0, self.loaded if argv[1:4] == ["show", "-p", "ExecStart"] else "", "")

    def core_act(self, _, act, *args, **__):
        self.assertEqual(act, "under")
        try:
            return core_release.under(self.cores, self.gateways, *args)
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

    def links(self):
        """The numbers of `serving`, `current`, `previous` and `lowest`."""
        return tuple(int(tag[-1]) if (tag := fleet_body.link(name)) else None for name in ("serving", "current", "previous", "lowest"))

    def test_up_the_core_after_it_down_the_core_before(self):
        self.go(TWO)
        self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))
        self.assertFalse(self.use("c"))
        self.assertTrue(self.use("b"))
        with self.assertRaisesRegex(fleet_body.Failed, "core-bbbbbbbb: 0 Topics, and it is the one that serves"):
            self.back()
        self.assertTrue(self.use("a"))
        self.topics = {"core-bbbbbbbb": ["t1", "t2"]}
        with self.assertRaisesRegex(fleet_body.Failed, r"core-bbbbbbbb: 2 Topics \(t1, t2\)"):
            self.back()
        self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))
        self.topics = {}
        self.back()
        self.assertEqual((self.runs, self.links()), (ONE, (1, 1, None, 1)))
        self.assertRaisesRegex(fleet_body.Failed, "no earlier release", self.back)  # one change back, and not one more each time that it is asked
        self.assertFalse(self.use("b"))
        self.go(TWO)
        self.go(TWO)  # where it is already
        self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))

    def test_a_cut_at_any_step_and_the_same_again_or_another(self):
        for first in (TWO, ONE):
            for then in (ONE, TWO, THREE, "back"):
                for steps in itertools.count():
                    self.reset()
                    if first == ONE:
                        self.go(TWO)
                    self.use("a")
                    if not self.cut(first, steps):
                        break
                    with self.subTest(first=first, then=then, steps=steps):
                        self.look()
                        if then == "back" and not fleet_body.way_back():  # nothing had begun, or it had ended
                            self.assertEqual((self.links()[:2], self.links()[3]), ((1, 1), 1))
                            continue
                        self.back() if then == "back" else self.go(then)
                        to = 1 if then == "back" else int(then[-1])
                        self.assertEqual((int(self.runs[-1]), self.links()[:2], self.links()[3]), (to, (to, to), to))
                        self.start()
                        self.look()
                self.assertGreaterEqual(steps, 5)

    def test_two_cuts_in_a_row_and_what_starts_by_itself_then(self):
        for first, second in ((ONE, TWO), (TWO, ONE), (ONE, THREE), (ONE, ONE), (TWO, TWO)):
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
                            n = int(second[-1])
                            self.assertEqual((self.runs, self.links()[:2], self.links()[3]), (second, (n, n), n))
                            self.start()
                            self.look()
                    if ended:
                        break
                one += 1
            self.assertGreaterEqual(one, 5)

    def test_one_that_does_not_serve_and_the_one_that_worked_comes_back(self):
        for first in (TWO, ONE):  # up and down
            for steps in itertools.count():
                self.reset()
                if first == ONE:
                    self.go(TWO)
                self.use("a")
                worked, was = self.runs, self.links()
                self.bad = {first}
                try:
                    with self.assertRaisesRegex(fleet_body.Failed, "restored"):
                        self.left = steps
                        self.go(first)
                    self.assertEqual((self.runs, self.links()), (worked, was))
                    break
                except Cut:
                    self.look()
                    self.bad, self.left = set(), None
                    self.go(first)
                    self.assertEqual((self.runs, self.links()[:2]), (first, (int(first[-1]),) * 2))
            self.assertGreaterEqual(steps, 5)

    def test_neither_serves_and_then_one_does(self):
        self.go(TWO)
        self.use("b")
        self.bad = {TWO, THREE}
        self.assertRaisesRegex(fleet_body.Failed, "down", self.go, THREE)
        self.bad = set()
        self.assertFalse(self.use("c"))
        self.assertRaisesRegex(fleet_body.Failed, "it is the one that serves", self.back)
        self.go(TWO)
        self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))

    def test_the_way_back_is_known_after_a_cut_of_it_and_the_later_one_again(self):
        for steps in itertools.count():
            self.reset()
            self.go(TWO)
            self.use("a")
            was_cut = self.cut(ONE, steps)
            with self.subTest(steps=steps):
                self.go(TWO)
                self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))
                self.back()
                self.assertEqual((self.runs, self.links()), (ONE, (1, 1, None, 1)))
            if not was_cut:
                break
        self.assertGreaterEqual(steps, 5)

    def test_a_gateway_that_is_down(self):
        for then in (TWO, ONE, THREE):
            for steps in itertools.count():
                self.reset()
                self.go(TWO)
                self.use("a")
                if not self.cut(ONE, steps):
                    break
                self.runs, self.busy = None, 1  # with no process there are no turns to wait for
                with self.subTest(then=then, steps=steps):
                    self.go(then)
                    self.assertEqual((self.runs, self.links()[0]), (then, int(then[-1])))
                self.busy = 0
            self.assertGreaterEqual(steps, 5)

    def test_a_core_that_was_found_later_stops_a_change_that_was_cut_too(self):
        """A Topic goes back to core-b while the Gateway waits, and the act is cut as soon as `lowest` is down: asked again it looks again."""
        self.go(TWO)
        self.use("a")
        self.assertTrue(self.cut(ONE, 2))
        self.assertEqual(self.links(), (2, 2, 1, 1))
        self.topics = {"core-bbbbbbbb": ["t1"]}
        self.assertRaisesRegex(fleet_body.Failed, "core-bbbbbbbb: 1 Topics", self.go, ONE)
        self.assertEqual(self.runs, TWO)
        self.topics = {}
        self.go(ONE)

    def test_what_starts_while_it_waits_is_seen_before_the_gateway_goes_down(self):
        self.go(TWO)
        self.use("a")

        def copied(*_):
            self.topics = {"core-bbbbbbbb": ["t1"]}
        with mock.patch.object(fleet_body, "copy_journal", copied), self.assertRaisesRegex(fleet_body.Failed, "core-bbbbbbbb: 1 Topics"):
            self.go(ONE)
        self.assertEqual((self.runs, self.links()), (TWO, (2, 2, 1, 2)))

    def test_what_is_busy_or_fails_its_checks_leaves_all_as_it_was(self):
        was = self.there()
        self.busy = 1
        self.assertRaisesRegex(fleet_body.Failed, "deferred_busy", self.go, TWO)
        self.runs, self.mute = None, 1  # one that is not known to be down is waited for
        self.assertRaisesRegex(fleet_body.Failed, "deferred_busy", self.go, TWO)
        self.runs, self.busy = ONE, 0
        with mock.patch.object(fleet_body, "candidate_checks", lambda *_: [{"check": "preflight", "ok": False, "detail": "no"}]), \
                self.assertRaisesRegex(fleet_body.Failed, "candidate checks failed"):
            self.go(TWO)
        self.assertRaisesRegex(fleet_body.Failed, "is not installed here", self.go, "gateway-2026.12.01.9")
        (self.gateways / ".serve.lock").unlink()
        self.assertEqual({k: v[:2] for k, v in self.there().items() if k != str(self.gateways)}, {k: v[:2] for k, v in was.items() if k != str(self.gateways)})

    def test_one_change_at_a_time_of_the_gateway_or_of_the_core(self):
        self.assertFalse(fleet_body.changing())
        with fleet_body.alone():
            self.assertTrue(fleet_body.changing())
            self.assertRaisesRegex(fleet_body.Failed, "another change", self.go, TWO)
        with open(self.cores / "use.lock") as lock:  # `daimon-release use` goes on
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertRaisesRegex(fleet_body.Failed, "use.lock is held", self.go, TWO)
        self.go(TWO)

    # -- what the installer refuses, and does not convert

    def there(self):
        """Every file, folder and link of this body, with its content and when it was written."""
        return {str(p): (p.lstat().st_mode, os.readlink(p) if p.is_symlink() else p.read_bytes() if p.is_file() else None, p.lstat().st_mtime_ns)
                for p in (self.tmp, *self.tmp.rglob("*"))}

    def refused(self, why):
        """Every act is refused for WHY, and not one byte changes."""
        kit = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (kit / "body.json").write_text(json.dumps({**self.spec, "tag": THREE}))
        was = self.there()
        self.assertTrue(any(why in one for one in fleet_body.refusals(self.spec)), (why, fleet_body.refusals(self.spec)))
        for act in (("serve", TWO), ("serve", ONE), ("back",), ("core", "use", "core-aaaaaaaa"), ("core", "use", "none"), ("core", "install", "core-aaaaaaaa", "d", "p")):
            self.assertRaisesRegex(fleet_body.Failed, f"(?s)refused: .*{re.escape(why)}.*; nothing changed", self.main, *act)
        self.assertRaisesRegex(fleet_body.Failed, re.escape(why), fleet_body.install, kit)
        self.assertEqual(self.there(), was)

    def test_one_release_without_a_readable_mark_and_nothing_is_done(self):
        for at in (self.cores / "core-11111111", self.cores / "core-m12c-by-hand"):  # whatever its name, and also one that does not serve
            at.mkdir()
            self.refused(f"{at} has no readable mark")
            at.rmdir()
        for release in (self.cores / "core-aaaaaaaa", self.gateways / ONE):  # ONE is what `serving`, `current` and `lowest` name
            mark = release / fleet_body.RULE
            for spoil in (mark.unlink, lambda: mark.write_text("2\n"), lambda: mark.write_bytes(b"\xff\xfe"), lambda: (mark.unlink(), mark.mkdir())):
                spoil()
                self.refused(f"{release} has no readable mark")
                if mark.is_dir():
                    mark.rmdir()
                mark.write_text("1\n")
        (self.gateways / ONE / "holds").unlink()
        self.refused(f"{self.gateways / ONE} has no readable mark")

    def test_one_that_is_asked_for_has_to_have_it(self):
        (self.gateways / TWO / fleet_body.RULE).unlink()
        was = self.there()
        self.assertRaisesRegex(fleet_body.Failed, f"{TWO} has no readable mark", self.go, TWO)
        self.assertEqual(self.there(), was)

    def test_cores_that_the_installer_did_not_put_here(self):
        (self.gateways / "lowest").unlink()
        self.refused("lowest is not there")
        (self.gateways / "lowest").symlink_to(ONE)
        (self.cores / "gateway").unlink()
        self.refused("not put here by this installer: core-aaaaaaaa, core-bbbbbbbb, core-cccccccc")
        (self.cores / "gateway").symlink_to("/elsewhere")
        self.refused("not put here by this installer")

    def test_a_live_file_that_does_not_name_the_link_is_shown_and_not_touched(self):
        for spoil in (lambda: self.config.write_text(f'a = 1\nworker = "{self.gateways}/{ONE}/adapters/x"\ncwd = "{self.tmp}/conv/{ONE}-conversation"\n'),
                      lambda: self.file.write_text(f"[Service]\nExecStart={self.gateways}/{ONE}/daimon-gateway {self.config}\n")):
            self.reset()
            spoil()
            self.loaded = self.file.read_text().split("ExecStart=")[1]
            if "a = 1" in self.config.read_text():
                self.refused(f'{self.config}:2: worker = "{self.gateways}/serving/adapters/x"')
                self.refused(f'{self.config}:3: cwd = "{self.tmp}/conv/serving-conversation"')
            else:
                self.refused(f"{self.file}:2: ExecStart={self.gateways}/serving/daimon-gateway {self.config}")
        self.reset()
        self.loaded = f"{self.gateways}/{ONE}/daimon-gateway {self.config}"
        self.refused("systemctl daemon-reload")
        self.file.write_text("[Service]\nExecStart=/elsewhere/daimon-gateway\n")
        self.loaded = "/elsewhere/daimon-gateway"
        self.refused(f"g: ExecStart={self.gateways}/serving/daimon-gateway")

    def test_what_is_shown_is_all_that_whoever_runs_the_machine_writes(self):
        self.reset(first=True)
        console = self.tmp / "consoles/7/adapter"
        console.parent.mkdir(parents=True)
        console.symlink_to(f"{self.gateways}/{ONE}/adapters/claude")
        (self.gateways / "serving").unlink()
        (self.tmp / "conv/serving-conversation").unlink()
        text = self.config.read_text()
        for path in (self.config, self.file):
            path.write_text(path.read_text().replace("/serving/", f"/{ONE}/"))
        self.loaded = self.loaded.replace("/serving/", f"/{ONE}/")
        *lines, last = fleet_body.lines(self.spec)
        self.assertEqual([line.split()[0] for line in lines[:2]], ["ln", "ln"])  # first what the unit would start
        self.assertEqual(last, "systemctl daemon-reload")
        for line in lines:
            if line.startswith("ln "):
                subprocess.run(line, shell=True, check=True)
            else:
                path, n, to = line.split(":", 2)
                there = Path(path).read_text().splitlines()
                there[int(n) - 1] = to[1:]
                Path(path).write_text("\n".join(there) + "\n")
        self.assertEqual(self.config.read_text(), text)  # and the label with the tag in it stays
        self.assertEqual(os.readlink(console), f"{self.gateways}/serving/adapters/claude")
        self.assertEqual(fleet_body.lines(self.spec), ["systemctl daemon-reload"])
        self.loaded = self.file.read_text().split("ExecStart=")[1]
        self.assertEqual(fleet_body.refusals(self.spec), [])
        was = [self.config.stat(), self.file.stat()]
        for act in (TWO, THREE):
            self.go(act)
        self.back()
        self.assertEqual([self.config.stat(), self.file.stat()], was)  # from then on only the link changes

    # -- from nothing

    def test_the_first_one_cut_at_any_step(self):
        (self.gateways / ONE / fleet_body.RULE).unlink()  # what a body has before the first release of the installer
        for bad in (set(), {TWO}):
            for steps in itertools.count():
                self.reset(first=True)
                self.bad = bad
                try:
                    was_cut = self.cut(TWO, steps)
                except fleet_body.Failed as error:  # it came back
                    self.assertIn("restored", str(error))
                    self.assertEqual((self.runs, self.links()[0], self.links()[1]), (ONE, 1, None))
                    self.assertRaisesRegex(fleet_body.Failed, "`gateway deploy` first", self.main, "core", "use", "none")
                    break
                self.bad = set()
                if was_cut and not fleet_body.link("lowest"):
                    self.assertRaisesRegex(fleet_body.Failed, "`gateway deploy` first", self.main, "core", "use", "none")
                self.go(TWO)
                self.assertEqual((self.runs, self.links()[:2], self.links()[3]), (TWO, (2, 2), 2))
                if fleet_body.link("previous"):
                    self.assertRaisesRegex(fleet_body.Failed, f"{ONE} has no readable mark", self.back)
                if not was_cut:
                    break
            self.assertGreaterEqual(steps, 5)

    def test_the_core_waits_for_the_gateway_that_worked(self):
        self.go(TWO)
        self.runs = ONE
        with self.assertRaisesRegex(fleet_body.Failed, "`gateway deploy` first"):
            self.main("core", "use", "core-bbbbbbbb")

    def test_a_body_with_no_core_is_asked_nothing_of_it(self):
        for spec in (self.spec, {k: v for k, v in self.spec.items() if k != "core_releases"}):
            self.spec = spec
            self.reset(first=True)
            with mock.patch.object(fleet_body, "core_act", self.fail):
                self.go(TWO)
                self.go(THREE)
                self.back()


class CoreRelease(unittest.TestCase):
    """Packed from this very commit with stand-ins for the programs, installed and used by its own daimon-release."""
    REPO = Path(__file__).resolve().parents[2]

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.home, self.releases, self.gateways = (self.tmp / n for n in ("home", "releases", "gateways"))
        self.home.mkdir()
        for tag, commits in ((OLD, "a"), (NEW, "abc")):
            (self.gateways / tag).mkdir(parents=True)
            (self.gateways / tag / "holds").write_text("".join(f"{x * 8}\n" for x in commits))
        self.lowest(NEW)
        self.enterContext(mock.patch.dict(os.environ, {"HOME": str(self.home), "PYTHONDONTWRITEBYTECODE": "1"}))

    def lowest(self, tag):
        (self.gateways / "lowest").unlink(missing_ok=True)
        (self.gateways / "lowest").symlink_to(tag)

    def pack(self, letter, complete=True, repo=REPO, more="", private=()):
        commit, programs = letter * 40, self.tmp / f"bin-{letter}"
        programs.mkdir(exist_ok=True)
        for name in core_release.PROGRAMS:
            (programs / name).write_text(f"#!/bin/sh\necho '{{\"commit\": \"{commit}\"}}'\n{more}")
        out = self.tmp / f"{letter}.tgz"
        digest = core_release.pack(repo, "HEAD", programs, {"commit": commit, "complete": complete}, f"{letter}\n", out, 1, private)
        return core_release.name_of(commit), digest, out

    def install(self, *package):
        return core_release.install(self.releases, self.gateways, *package)["installed"]

    def use(self, name):
        return core_release.use(self.releases, name)

    def by_command(self, *args):
        """What a person of the body runs: daimon-release of the release that is installed, not of the tool."""
        own = next(p for p in sorted(self.releases.glob("core-*")) if (p / core_release.RULE).exists())
        return subprocess.run([sys.executable, str(own / "scripts/topic/daimon-release"), *args], capture_output=True, text=True,
                              env={**os.environ, "DAIMON_CORE_RELEASES": str(self.releases)})

    def topic(self, file):
        entry = self.home / ".local/state/daimon-t1/entry.json"
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_text(json.dumps({"conversation": {}, "adapter": {"command": [f"{{release}}/{file}"]}}))
        (entry.parent / "core").mkdir(exist_ok=True)
        (entry.parent / "core/core.sqlite").touch()
        unit = self.home / ".config/systemd/user/daimon-t1.service"
        unit.parent.mkdir(parents=True, exist_ok=True)
        unit.touch()

    def test_there_and_back_leaves_nothing_but_releases(self):
        one, two = self.pack("a"), self.pack("b")
        self.assertEqual(self.pack("a"), one)  # the same bytes again
        (self.releases / ".install-x/core-aaaaaaaa").mkdir(parents=True)  # one that was cut
        self.assertEqual(self.install(*one), "new")
        self.assertIsNone(core_release.serving(self.releases))
        self.assertEqual(self.use(one[0])["before"], "none")
        self.assertEqual(self.install(*one), "already")
        self.install(*two)
        self.assertEqual(core_release.serving(self.releases), one[0])
        self.assertEqual([self.use(name)["used"] for name in (two[0], one[0], "none", "none")], ["new", "new", "new", "already"])
        self.assertEqual(core_release.status(self.releases), {"serving": None, "installed": [one[0], two[0]], "runs": {}})
        self.assertEqual((list(self.home.rglob("*")), list(self.releases.glob(".*"))), ([], []))

    def test_from_nothing_it_is_bound_to_its_gateway_before_there_is_a_command_to_choose(self):
        real, seen, package = subprocess.run, [], self.pack("b")

        def run(argv, *args, **more):
            seen.append(os.readlink(self.releases / "gateway") == str(self.gateways) and not list(self.releases.glob("core-*")))
            return real(argv, *args, **more)
        with mock.patch.object(core_release.subprocess, "run", run):
            self.install(*package)
        self.assertEqual(seen[:2], [True, True])  # its check and the sync, before it is put there
        self.lowest(OLD)
        for ask in (lambda: self.by_command("use", "core-bbbbbbbb"), lambda: core_release._release(self.releases, "use", "core-bbbbbbbb")):
            done = ask()
            self.assertIn(f"the Gateway {OLD} is of before core-bbbbbbbb: the Gateway goes up first", done.stdout + done.stderr)
            self.assertTrue(done.returncode)
        self.assertRaisesRegex(core_release.Refused, "is of before core-bbbbbbbb", self.use, "core-bbbbbbbb")
        (self.gateways / "lowest").unlink()  # it is not known: none
        self.assertTrue(self.by_command("use", "core-bbbbbbbb").returncode)
        self.assertIsNone(core_release.serving(self.releases))
        self.lowest(NEW)
        self.assertEqual(self.by_command("use", "core-bbbbbbbb").returncode, 0)
        self.assertEqual(core_release.serving(self.releases), "core-bbbbbbbb")

    def test_a_release_without_the_mark_does_not_come_in_and_is_not_chosen(self):
        name = self.pack("a")[0]
        listed = core_release.tree_files(self.REPO, "HEAD")
        with mock.patch.object(core_release, "tree_files", lambda *_: {to: of for to, of in listed.items() if to != core_release.RULE}):
            before = self.pack("b")
        self.assertRaisesRegex(core_release.Refused, "core-bbbbbbbb has no readable mark", self.install, *before)
        self.assertEqual([p.name for p in self.releases.glob("core-*")], [])
        self.install(*self.pack("a"))
        self.use(name)
        shutil.copytree(self.releases / name, self.releases / "core-bbbbbbbb", symlinks=True)  # by hand
        (self.releases / "core-bbbbbbbb" / core_release.RULE).unlink()
        of = core_release.topics_of(self.releases)
        self.assertRegex(of.past_the_gateway("core-bbbbbbbb"), "no readable mark")
        self.assertIsNone(of.past_the_gateway(name))

    def test_a_folder_that_no_installer_made_goes_on_as_before(self):
        """The old way: with no RELEASES/gateway nothing is judged, and a release without the mark is chosen."""
        name = self.pack("a")[0]
        self.install(*self.pack("a"))
        (self.releases / "gateway").unlink()
        self.assertIsNone(core_release.topics_of(self.releases).past_the_gateway("core-11111111"))
        self.assertEqual(self.by_command("use", name).returncode, 0)

    def test_the_gateway_goes_down_only_under_what_every_topic_runs(self):
        self.install(*self.pack("a"))
        self.install(*self.pack("b"))
        self.use("core-bbbbbbbb")
        with self.assertRaisesRegex(core_release.Refused, "core-bbbbbbbb: 0 Topics, and it is the one that serves"):
            core_release.under(self.releases, self.gateways, OLD)
        self.use("core-aaaaaaaa")
        core_release.under(self.releases, self.gateways, OLD)
        self.topic("bin/daimon-claude-adapter")
        unit = self.home / ".config/systemd/user/daimon-t1.service"

        @contextlib.contextmanager
        def topic_is(state, running):
            real, told = core_release.topics_of, subprocess.CompletedProcess([], 0, json.dumps({"topics": [{"topic": "t1", "running": running}]}), "")

            def topics_of(*args):
                of = real(*args)
                of.state = lambda _: state
                return of
            with mock.patch.object(core_release, "topics_of", topics_of), mock.patch.object(core_release, "_release", lambda *_: told):
                yield
        for state, running, names, refused in (("up", "core-aaaaaaaa", "", None), ("up", "core-bbbbbbbb", "", r"core-bbbbbbbb: 1 Topics \(t1\)"),
                                               ("up", None, "", "what it runs is not known: 1 Topics"), ("down", "core-bbbbbbbb", "", None),
                                               ("down", None, f"ExecStart={self.releases}/core-bbbbbbbb/bin/daimon-entry", "core-bbbbbbbb: 1 Topics")):
            unit.write_text(names)
            with self.subTest(state=state, running=running), topic_is(state, running):
                if refused:
                    self.assertRaisesRegex(core_release.Refused, refused, core_release.under, self.releases, self.gateways, OLD)
                else:
                    core_release.under(self.releases, self.gateways, OLD)

    def test_what_is_of_the_body_is_one_for_every_release_and_a_topic_is_not_left_without_one(self):
        self.install(*self.pack("a"))
        self.install(*self.pack("b"))
        self.use("core-aaaaaaaa")
        (self.releases / "core-aaaaaaaa/seed/t1.md").write_text("x")
        self.assertEqual((self.releases / "core-bbbbbbbb/seed/t1.md").read_text(), "x")
        self.topic("bin/daimon-claude-adapter")
        self.assertRaisesRegex(core_release.Refused, "t1 would have no release", self.use, "none")

    def test_what_is_not_whole_or_not_accepted_does_not_come_in(self):
        name, digest, archive = self.pack("a")
        cut = self.tmp / "cut.tgz"
        cut.write_bytes(archive.read_bytes()[:5000])
        for wrong in ((name, digest, cut), (name, core_release.sha256(cut), cut), ("core-bbbbbbbb", digest, archive), self.pack("c", complete=False)):
            with self.assertRaises(core_release.Refused, msg=wrong):
                self.install(*wrong)
        self.install(name, digest, archive)
        with open(self.releases / name / "scripts/topic/releases.py", "a") as out:
            out.write("#")
        self.assertRaisesRegex(core_release.Refused, "not whole: scripts/topic/releases.py", self.install, name, digest, archive)
        self.assertEqual([p.name for p in self.releases.glob("core-*")], [name])

    def test_root_installs_nothing(self):
        with mock.patch.object(os, "geteuid", return_value=0):
            for act in (lambda: self.install(*self.pack("a")), lambda: self.use("core-aaaaaaaa")):
                self.assertRaisesRegex(core_release.Refused, "not by root|not of root", act)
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
        (repo / core_release.LISTED).write_text((repo / core_release.LISTED).read_text().replace(core_release.RULE + "\n", ""))
        git("commit", "-qam", "x")
        self.assertRaisesRegex(core_release.Refused, "does not know the rule", self.pack, "a", repo=repo)


class CoreBuild(unittest.TestCase):
    def test_only_a_commit_of_the_default_branch_and_a_package_is_never_edited(self):
        tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        repo, packages = tmp / "repo", tmp / "packages"
        for folder in (repo, packages):
            folder.mkdir()

        def git(*args):
            return subprocess.run(["git", "-C", str(repo), "-c", "user.name=x", "-c", "user.email=x", *args], check=True, capture_output=True,
                                  text=True).stdout.strip()
        git("init", "-qb", "master")
        git("remote", "add", "origin", str(repo))
        git("commit", "-q", "--allow-empty", "-m", "x")
        commit = git("rev-parse", "HEAD")
        name = core_release.name_of(commit)
        (packages / f"{name}.tgz").write_bytes(b"x")
        (packages / f"{name}.json").write_text(json.dumps({"name": name, "commit": commit, "sha256": core_release.sha256(packages / f"{name}.tgz")}))
        gateway = types.SimpleNamespace(repo=str(repo), branch="master", cfg={})
        cfg = {"packages": str(packages), "build_worktree": str(tmp / "tree"), "cargo_target": str(tmp / "target")}
        self.assertEqual(dd.build_core(cfg, gateway, "master")["name"], name)
        (packages / f"{name}.tgz").write_bytes(b"y")
        self.assertRaisesRegex(dd.Refused, "never edited", dd.build_core, cfg, gateway, commit)
        git("checkout", "-qb", "other")
        git("commit", "-q", "--allow-empty", "-m", "y")
        self.assertRaisesRegex(dd.Refused, "is not on origin/master", dd.build_core, cfg, gateway, "other")
        self.assertRaisesRegex(dd.Refused, "--commit is required", dd.build_core, cfg, gateway, None)


if __name__ == "__main__":
    unittest.main()
