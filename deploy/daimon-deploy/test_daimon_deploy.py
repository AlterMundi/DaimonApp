"""Unit tests for daimon-deploy (standard library only)."""
import contextlib
import datetime
import io
import json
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
    current = releases / "current"
    if current.is_symlink():
        current.unlink()
    current.symlink_to(tag)
    with open(releases / "history.jsonl", "a") as stream:
        stream.write(json.dumps({"tag": tag, "outcome": "serving", "canary": canary,
                                 "at": "2026-12-13T05:00:00Z"}) + "\n")
    return releases


class FakeFleet:
    """Bodies serving a tag; update_body moves a body to the target unless told otherwise."""

    def __init__(self, serving, outcomes=None, reachable=None):
        self.serving = dict(serving)
        self.outcomes = outcomes or {}
        self.reachable = reachable or {}
        self.updated = []

    def route(self, body, argv, stdin=None, timeout=None):
        name = body["name"]
        if not self.reachable.get(name, True):
            return 255, "", "ssh: connect to host: Connection timed out"
        return 0, json.dumps({"tag": self.serving[name], "drift": getattr(self, "drift", {}).get(name, {})}) + "\n", ""

    def update(self, body, target, request=None):
        name = body["name"]
        self.updated.append(name)
        outcome = self.outcomes.get(name, "serving")
        if outcome == "serving":
            self.serving[name] = target["tag"]
        return {"outcome": outcome, "reason": None if outcome == "serving" else "verify failed",
                "after": {"tag": self.serving[name]}}


def _fleet(tmp, fake, published, clock=None, **cfg):
    releases = Path(tmp) / "releases"
    section = {"bodies": [{"name": n} for n in fake.serving], "state_dir": str(Path(tmp) / "state"), **cfg}
    instance = fleet.Fleet(section, releases, route=fake.route, publish=published.append,
                           clock=clock or (lambda: 2_000_000_000))
    instance.update_body = fake.update
    return instance


def _all(instance):
    return instance.run([b["name"] for b in instance.bodies])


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
                self.assertTrue({"daimon-gateway", "teledaimon", "release.json", "source-head",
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


class FleetPropagation(unittest.TestCase):
    def test_behind_bodies_are_updated_in_order_and_current_ones_left_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            fake = FakeFleet({"oliva": "gateway-2026.12.10.17", "eko": "gateway-2026.12.13.4",
                              "pixin": "gateway-2026.12.10.17"})
            published = []
            result = _all(_fleet(tmp, fake, published))
            self.assertEqual(fake.updated, ["oliva", "pixin"])
            self.assertEqual({n: b["outcome"] for n, b in result["bodies"].items()},
                             {"oliva": "serving", "eko": "current", "pixin": "serving"})
            self.assertEqual(published, [])

    def test_a_failed_body_halts_the_tag_and_raises_an_alert_until_it_catches_up(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            fake = FakeFleet({"oliva": "gateway-2026.12.10.17", "eko": "gateway-2026.12.10.17"},
                             outcomes={"oliva": "rolled_back"})
            published = []
            first = _all(_fleet(tmp, fake, published))
            self.assertEqual(fake.updated, ["oliva"])  # eko is not attempted after the failure
            self.assertEqual(first["bodies"]["eko"]["outcome"], "halted")
            oliva = [p for p in published if p["summary"].startswith("Fleet body oliva ")]
            self.assertEqual(len(oliva), 1)
            self.assertEqual((oliva[0]["severity"], oliva[0]["processing_state"], oliva[0]["revision"]),
                             ("error", "open", 1))
            self.assertTrue(oliva[0]["work_preserved"])
            # the next automatic pass does not retry the failed body
            fake.outcomes = {}
            _all(_fleet(tmp, fake, published))
            self.assertEqual(fake.updated, ["oliva"])
            # an operator retry of that body succeeds; its incident resolves, the halt lifts
            _fleet(tmp, fake, published).run(only=["oliva"], force=True)
            self.assertEqual(fake.updated, ["oliva", "oliva"])
            resolved = [p for p in published if p["incident_id"] == oliva[0]["incident_id"]][-1]
            self.assertEqual((resolved["processing_state"], resolved["revision"]), ("resolved", 2))
            third = _all(_fleet(tmp, fake, published))
            self.assertEqual(fake.updated, ["oliva", "oliva", "eko"])
            self.assertEqual(third["alerts"]["open"], [])

    def test_a_held_body_is_not_updated_and_its_alert_stays_open(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            fake = FakeFleet({"eko": "gateway-2026.12.10.17", "oliva": "gateway-2026.12.10.17"})
            published = []
            instance = _fleet(tmp, fake, published, behind_grace_minutes=0)
            instance.bodies[1]["hold"] = "matrix transport maintenance"
            result = _all(instance)
            self.assertEqual(fake.updated, ["eko"])  # the held body is skipped, the others proceed
            self.assertEqual(result["bodies"]["oliva"]["outcome"], "held")
            self.assertEqual(result["alerts"]["open"], ["oliva"])
            self.assertIn("hold: matrix transport maintenance", published[-1]["summary"])
            _all(instance)
            self.assertEqual(fake.updated, ["eko"])
            self.assertEqual(len(published), 1)  # unchanged: no new revision
            # an explicit operator update still reaches it; the alert then closes
            instance.run(only=["oliva"], force=True)
            self.assertEqual(fake.updated, ["eko", "oliva"])
            self.assertEqual(published[-1]["processing_state"], "resolved")
            self.assertNotIn("hold", fleet.body_spec(instance.bodies[1]))

    def test_drift_raises_a_warning_and_closes_when_cleared(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            fake = FakeFleet({"oliva": "gateway-2026.12.13.4"})
            fake.drift = {"oliva": {"release_owned_copies": {"/home/agent/x/matrix_operator.py": ["~/.config/g.toml"]},
                                    "other_releases": {}, "stale_adapter_links": {}}}
            published = []
            result = _all(_fleet(tmp, fake, published))
            self.assertEqual(result["alerts"]["open"], ["oliva:drift"])
            self.assertEqual((published[-1]["phase"], published[-1]["severity"]), ("fleet_drift", "warning"))
            self.assertIn("matrix_operator.py", published[-1]["summary"])
            _all(_fleet(tmp, fake, published))
            self.assertEqual(len(published), 1)
            fake.drift = {}
            result = _all(_fleet(tmp, fake, published))
            self.assertEqual(published[-1]["processing_state"], "resolved")
            self.assertEqual(result["alerts"]["open"], [])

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

    def test_a_busy_body_is_deferred_without_halting_the_others(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            fake = FakeFleet({"oliva": "gateway-2026.12.10.17", "eko": "gateway-2026.12.10.17"},
                             outcomes={"oliva": "deferred_busy"})
            _all(_fleet(tmp, fake, []))
            self.assertEqual(fake.updated, ["oliva", "eko"])
            fake.outcomes = {}
            _all(_fleet(tmp, fake, []))  # retried on the next pass
            self.assertEqual(fake.updated, ["oliva", "eko", "oliva"])

    def test_behind_alert_waits_for_the_grace_and_closes_on_catch_up(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4")
            served = fleet._parse_iso("2026-12-13T05:00:00Z")
            fake = FakeFleet({"eko": "gateway-2026.12.10.17"}, reachable={"eko": False})
            published = []
            now = [served + 60]
            run = lambda: _all(_fleet(tmp, fake, published, clock=lambda: now[0], behind_grace_minutes=30))  # noqa: E731
            run()
            self.assertEqual([p["problem_code"] for p in published], ["observation_unreadable"])
            fake.reachable = {}
            fake.outcomes = {"eko": "deferred_busy"}
            run()  # behind within the grace: the unreachable incident is revised, not a new one
            self.assertEqual(len({p["incident_id"] for p in published}), 1)
            now[0] = served + 31 * 60
            run()
            self.assertEqual(published[-1]["problem_code"], "observation_stale")
            self.assertEqual(published[-1]["severity"], "warning")
            run()  # unchanged: no new revision
            count = len(published)
            run()
            self.assertEqual(len(published), count)
            fake.outcomes = {}
            run()
            self.assertEqual(published[-1]["processing_state"], "resolved")
            self.assertEqual(len({p["incident_id"] for p in published}), 1)

    def test_fleet_history_lines_do_not_hide_the_pool_host_canary(self):
        with tempfile.TemporaryDirectory() as tmp:
            releases = _release(tmp, "gateway-2026.12.13.4")
            with open(releases / "history.jsonl", "a") as stream:
                stream.write(json.dumps({"component": "fleet", "body": "eko", "tag": "gateway-2026.12.13.4",
                                         "outcome": "serving"}) + "\n")
            target = _fleet(tmp, FakeFleet({"eko": "gateway-2026.12.13.4"}), []).target()
            self.assertEqual((target["tag"], target["canary"]), ("gateway-2026.12.13.4", "verified"))

    def test_an_unverified_pool_host_canary_holds_updates(self):
        with tempfile.TemporaryDirectory() as tmp:
            _release(tmp, "gateway-2026.12.13.4", canary="failed")
            fake = FakeFleet({"oliva": "gateway-2026.12.10.17"})
            result = _all(_fleet(tmp, fake, []))
            self.assertEqual(fake.updated, [])
            self.assertIn("not verified", result["held"])
            self.assertEqual(result["bodies"]["oliva"]["outcome"], "behind")


class FleetBody(unittest.TestCase):
    def test_tag_pattern_does_not_match_a_longer_tag(self):
        pattern = fleet_body.tag_pattern("gateway-2026.12.10.1")
        self.assertIsNone(pattern.search("/opt/daimon-gateway/releases/gateway-2026.12.10.17/x"))
        self.assertTrue(pattern.search("/opt/daimon-gateway/releases/gateway-2026.12.10.1/x"))
        self.assertTrue(pattern.search("/var/lib/daimon-app/gateway-2026.12.10.1-conversation"))

    def test_live_files_skip_preimages_backups_and_binaries_and_rewrite_keeps_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            old, new = "gateway-2026.12.10.17", "gateway-2026.12.13.4"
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
            files = fleet_body.live_files(spec, old)
            self.assertEqual(files, [str(root / "units/gw.service")])
            fleet_body.rewrite(files, old, new)
            self.assertIn(new, (root / "units/gw.service").read_text())
            self.assertEqual((root / "units/gw.service").stat().st_mode & 0o777, 0o640)
            self.assertEqual((root / "units/gw.service.before-1017").read_text(), old)

    def test_restore_returns_the_profile_with_its_recorded_owner_and_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / "cfg" / "gateway.toml"
            config.parent.mkdir()
            config.write_text("new\n")
            config.chmod(0o644)
            backup = root / "bk"
            (backup / "config-daimon-gateway").mkdir(parents=True)
            (backup / "config-daimon-gateway" / "gateway.toml").write_text("old\n")
            (backup / "config-daimon-gateway" / "gateway.toml").chmod(0o644)
            (backup / "config-owner.json").write_text(json.dumps([os.getuid(), os.getgid(), 0o100600]))
            (backup / "links.json").write_text("{}")
            fleet_body.restore_files({"config": str(config), "service_user": "root"}, backup)
            self.assertEqual(config.read_text(), "old\n")
            self.assertEqual(config.stat().st_mode & 0o777, 0o600)
            self.assertEqual((config.stat().st_uid, config.stat().st_gid), (os.getuid(), os.getgid()))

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
        spec = {"config": "/c.toml", "consoles": ["default-46.json"], "console_profiles": "/p",
                "service_user": "root", "owner_profile": "/absent"}
        cases = (([0], True, 1, ""), ([1, 0], True, 2, ""),
                 ([1, 1], False, 2, "check-profile: ValueError: Console subscription unverified"))
        original = fleet_body.run
        try:
            for codes, ok, attempts, detail in cases:
                answers = list(codes)
                pauses = []

                def fake(argv, **_):
                    if "--check-profile" not in [str(a) for a in argv]:
                        return subprocess.CompletedProcess(argv, 0, "", "")
                    code = answers.pop(0)
                    return subprocess.CompletedProcess(
                        argv, code, "", "" if code == 0 else "check-profile: ValueError: Console subscription unverified")

                fleet_body.run = fake
                checks = fleet_body.candidate_checks(spec, Path("/rel"), sleep=pauses.append)
                console = [c for c in checks if c["check"] == "console default-46.json"][0]
                self.assertEqual((console["ok"], console["attempts"], console["detail"]), (ok, attempts, detail), codes)
                self.assertEqual(pauses, [10] if attempts == 2 else [])
                self.assertEqual(answers, [])
        finally:
            fleet_body.run = original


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


class FleetActs(unittest.TestCase):
    """What an operator types: which bodies, and whether anything changes."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.releases = _release(self.tmp, "gateway-2026.12.13.4")
        self.fake = FakeFleet({"eko": "gateway-2026.12.10.1", "oliva": "gateway-2026.12.10.1"})
        self.asked = []
        self.cfg = {"fleet": {"auto": True, "bodies": [{"name": "eko"}, {"name": "oliva"}], "state_dir": str(self.tmp / "state")}}

    def main(self, *argv):
        """(exit code, what was printed) of the whole command."""
        def route(_, body, argv, stdin=None, timeout=None):
            self.asked.append((body["name"], argv[3]))
            return self.fake.route(body, argv)
        out = io.StringIO()
        with mock.patch.object(fleet.Route, "__call__", route), mock.patch.object(dd, "load_config", lambda: {**self.cfg, "gateway": {}}), \
                mock.patch.object(dd, "Gateway", lambda _: types.SimpleNamespace(releases=self.releases)), contextlib.redirect_stdout(out), \
                mock.patch.object(fleet.Fleet, "update_body", lambda _, body, target, request=None: self.fake.update(body, target)):
            code = dd.main(["fleet", *argv])
        said = out.getvalue()
        return code, json.loads(said[said.index("\n{") if "\n{" in said else 0:] if "{\n" in said else "{}")

    def test_an_update_names_its_bodies(self):
        for wrong in ("update", "update --body eko --all", "update --all --automatic", "update --body ekko", "update --body eko --tag gateway-2026.12.10.1",
                      "update --all --force", "rollback", "rollback --all", "rollback --body eko --force", "check --body eko", "check --all"):
            self.assertEqual(self.main(*wrong.split()), (dd.EXIT_PRECONDITION, {}), wrong)
        self.assertEqual((self.asked, self.fake.updated), ([], []))
        self.main("update", "--body", "oliva", "--tag", "gateway-2026.12.13.4")
        self.assertEqual(self.fake.updated, ["oliva"])
        self.main("update", "--all")
        self.assertEqual(self.fake.updated, ["oliva", "eko"])

    def test_nobody_is_updated_by_looking_nor_without_saying_so_in_its_own_entry(self):
        code, out = self.main("check")
        self.assertEqual((code, {b["outcome"] for b in out["bodies"].values()}), (0, {"behind"}))
        self.main("update", "--automatic")
        self.assertEqual((self.fake.updated, {act for _, act in self.asked}), ([], {"status"}))
        self.cfg["fleet"]["bodies"][1]["automatic"] = True
        self.main("check")
        self.assertEqual(self.fake.updated, [])
        self.main("update", "--automatic")
        self.assertEqual(self.fake.updated, ["oliva"])

    def test_the_exit_code_says_that_a_body_failed(self):
        self.fake.outcomes = {"oliva": "rolled_back"}
        code, out = self.main("update", "--all")
        self.assertEqual((code, out["bodies"]["eko"]["outcome"], out["bodies"]["oliva"]["outcome"]), (dd.EXIT_BODY, "serving", "rolled_back"))
        self.fake.reachable = {"eko": False}
        self.assertEqual(self.main("check")[0], dd.EXIT_BODY)
        self.assertEqual(self.main("update", "--body", "oliva")[0], dd.EXIT_BODY)  # not tried again without --force

    def test_a_dry_run_changes_nothing(self):
        def there():
            return {str(p): (p.lstat().st_mtime_ns, p.read_bytes() if p.is_file() else b"") for p in self.tmp.rglob("*")}
        before = there()
        self.main("update", "--body", "eko", "--dry-run")
        code, out = self.main("rollback", "--body", "eko", "--dry-run")
        self.assertEqual((code, out["bodies"]["eko"]["outcome"]), (dd.EXIT_BODY, "refused"))  # nothing was updated: there is no way back
        self.assertIn("What was written stays", out["scope"])
        code, out = self.main("update", "--all", "--dry-run")
        self.assertEqual({n: (b["outcome"], b["to"]["gateway"]) for n, b in out["bodies"].items()},
                         dict.fromkeys(("eko", "oliva"), ("would_update", "gateway-2026.12.13.4")))
        self.assertEqual({act for _, act in self.asked}, {"status"})
        self.assertEqual((there(), self.fake.updated, code), (before, [], 0))


class Options(unittest.TestCase):
    """An option that would not be used is refused, and a dry run is decided before anything is built, fetched or launched."""

    def main(self, *argv, cfg=None):
        self.ran = []
        with mock.patch.object(dd, "load_config", lambda: cfg or {"gateway": {}}), mock.patch.object(dd, "Gateway", lambda _: None), \
                mock.patch.object(dd, "run", lambda *a, **k: self.ran.append(a)), mock.patch.object(dd, "git", lambda *a, **k: self.ran.append(a)):
            return dd.main(argv)

    def test_what_is_not_used_is_refused(self):
        for argv in ("gateway deploy --tag gateway-2026.12.13.4 --body eko", "gateway rollback --dry-run", "gateway gc --apply --dry-run",
                     "core install --commit x --dry-run", "core build --commit x --launch", "gateway update", "fleet check --dry-run",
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


OLD, NEW = "gateway-2026.12.10.1", "gateway-2026.12.13.4"


class FleetCore(unittest.TestCase):
    """The Gateway and the core of one commit, or neither; and what is asked of a body, kept until it is known how it ended."""

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        _release(self.tmp, NEW)
        self.packages = self.tmp / "packages"
        self.packages.mkdir()
        self.serves(OLD, None)
        self.acts, self.answers = [], {"update": (NEW, "core-cccccccc", "serving"), "rollback": (OLD, None, "went_back")}
        self.lost = set()  # acts that are done and whose answer does not arrive

        def route(body, argv, stdin=None, timeout=None):
            act = argv[3] if argv[0] == "python3" else argv[0]
            self.acts.append(act)
            if act == "dd":
                with tarfile.open(fileobj=io.BytesIO(stdin)) as kit:
                    self.kit = {m.name: kit.extractfile(m).read() for m in kit.getmembers()}
            if act == "status":
                return 0, json.dumps(self.serving) + "\n", ""
            if act not in ("update", "rollback", "resume"):
                return 0, "", ""
            spec = json.loads(self.kit["body.json"] if act == "update" else argv[4])
            kept = json.loads((self.tmp / "state/state.json").read_text())["bodies"]["eko"]
            self.assertEqual((kept["outcome"], kept["id"]), ("sent", spec["request"]))  # before it goes
            if act == "resume":
                act = self.serving["operation"]["direction"]
            tag, core, outcome = self.answers[act]
            self.serves(tag, core, {"id": spec["request"], "direction": act, "outcome": outcome})
            return (255, "", "connection lost") if act in self.lost else (0, json.dumps({"outcome": outcome}), "")
        self.route = route
        self.fleet = fleet.Fleet({"bodies": [{"name": "eko", "core_releases": "/home/agent/releases/daimon-core"}], "state_dir": str(self.tmp / "state")},
                                 self.tmp / "releases", route=lambda *a, **k: self.route(*a, **k), clock=lambda: 2_000_000_000, core_packages=str(self.packages))

    def serves(self, tag, core, operation=None):
        self.serving = {"tag": tag, "core": {"serving": core}, "operation": operation}

    def package(self, commit="c" * 40):
        (self.packages / "core-cccccccc.tgz").write_bytes(b"the core")
        (self.packages / "core-cccccccc.json").write_text(json.dumps({"name": "core-cccccccc", "commit": commit, "sha256": "d" * 64}))

    def update(self, force=False):
        self.acts.clear()
        entry = self.fleet.run(["eko"], force)["bodies"]["eko"]
        return entry["outcome"], entry["serving"], entry["core"], [a for a in self.acts if a in ("update", "rollback", "resume")]

    def test_a_body_that_takes_the_core_waits_for_its_package(self):
        for package in (lambda: None, lambda: self.package("c" * 39 + "d")):  # none, and one of another commit
            package()
            self.assertEqual(self.update(), ("core_missing", OLD, None, []))
        self.package()
        self.assertEqual(self.update(), ("serving", NEW, "core-cccccccc", ["update"]))
        self.assertEqual(self.kit["core.tgz"], b"the core")
        self.assertEqual(json.loads(self.kit["body.json"])["core"], {"name": "core-cccccccc", "sha256": "d" * 64})

    def test_a_body_behind_only_in_the_core_is_behind(self):
        target = self.fleet.target()
        for tag, core, behind in ((NEW, None, True), (NEW, "core-cccccccc", False), (OLD, "core-cccccccc", True)):
            seen = {"tag": tag, "core": {"serving": core}}
            self.assertEqual(self.fleet.behind(self.fleet.bodies[0], seen, target), behind, seen)
        self.assertFalse(self.fleet.behind({"name": "x"}, {"tag": NEW}, target))  # one that takes no core

    def test_one_that_went_back_is_not_updated_again_by_itself_also_when_its_answer_was_lost(self):
        self.package()
        for lost in (set(), {"rollback"}):
            self.assertEqual(self.update(force=True)[0], "serving")
            self.lost = lost
            out = self.fleet.rollback(["eko"])
            self.assertEqual((out["bodies"]["eko"]["serving"], out["bodies"]["eko"]["core"]), (OLD, None))
            self.assertEqual(out["bodies"]["eko"]["outcome"], "unknown" if lost else "went_back")
            self.assertIn("What was written stays", out["scope"])
            self.assertEqual(self.update(), ("went_back", OLD, None, []))

    def test_a_cut_of_the_fleet_itself_leaves_the_brake(self):
        self.package()
        self.update()
        self.route, route = lambda body, argv, **k: route(body, argv, **k) if argv[3:4] == ["status"] else (_ for _ in ()).throw(KeyboardInterrupt), self.route
        with self.assertRaises(KeyboardInterrupt):
            self.fleet.rollback(["eko"])
        self.serves(OLD, None)  # it went back, and does not say by what
        self.assertEqual(self.update(), ("back_not_begun", OLD, None, []))

    def test_what_has_no_answer_is_asked_to_the_body_before_anything_new(self):
        self.package()
        self.lost = {"update"}
        self.assertEqual(self.update()[0], "unknown")
        self.assertEqual(self.update(), ("current", NEW, "core-cccccccc", []))
        self.serves(OLD, None)  # nothing kept there: it did not begin
        self.fleet.save({"bodies": {"eko": {"tag": NEW, "act": "update", "id": "1", "outcome": "sent"}}})
        self.serving["running"] = True
        self.assertEqual(self.update(), ("in_progress", OLD, None, []))
        self.serving["running"] = False
        self.assertEqual(self.update()[3], ["update"])

    def test_a_pending_operation_is_taken_up_also_when_both_halves_look_right(self):
        self.package()
        self.serves(NEW, "core-cccccccc", {"id": "1", "direction": "update", "from": {"gateway": OLD}, "to": {"gateway": NEW}})
        self.assertEqual(self.fleet.check()["bodies"]["eko"]["outcome"], "pending")
        self.assertFalse(self.fleet.status()["bodies"]["eko"]["current"])
        self.assertEqual(self.update(), ("serving", NEW, "core-cccccccc", ["resume"]))
        self.assertEqual(self.update(), ("current", NEW, "core-cccccccc", []))
        self.serves(OLD, None, {"id": "2", "direction": "rollback", "from": {"gateway": NEW}, "to": {"gateway": OLD}})
        self.assertEqual(self.update(), ("went_back", OLD, None, ["resume"]))
        self.assertEqual(self.update(), ("went_back", OLD, None, []))


class Cut(BaseException):
    """The process, or the machine, ends here."""


class BodyOperation(unittest.TestCase):
    """An update and a rollback in a body whose units are simulated and whose files, links and record are real."""

    def setUp(self):
        tmp = self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.releases, self.config = tmp / "core", tmp / "gateway.toml"
        self.releases.mkdir()
        for tag in ("gateway-2026.12.01.1", "gateway-2026.12.01.2", "gateway-2026.12.01.3"):
            (tmp / "rel" / tag).mkdir(parents=True)
            (tmp / "conv" / f"{tag}-conversation").mkdir(parents=True)
        self.runs, self.bad, self.busy, self.refuses, self.backups = "gateway-2026.12.01.1", set(), 0, set(), 0
        self.config.write_text(f"{self.runs}\nset = 1\n")
        self.spec = {"name": "x", "core_releases": str(self.releases), "min_free_gb": 0, "gate_minutes": 0, "gateway_unit": "g", "stop_units": ["g"],
                     "config": str(self.config), "service_user": "root"}
        self.left = None  # how many more steps before the cut
        self.enterContext(mock.patch.multiple(
            fleet_body, REL_ROOT=tmp / "rel", CONV_ROOT=tmp / "conv", OPERATION=tmp / "operation.json", KIT=str(tmp / "kit-{tag}"),
            load_spec=lambda value: json.loads(Path(value).read_text() if not value.startswith("{") else value),
            serving=lambda _: {"tag": self.runs, "exe": "x"}, stage=lambda *_: [], live_files=lambda _, tag: [str(self.config)] if tag in self.config.read_text() else [],
            adapter_links=lambda _: {}, wait_quiet=lambda *_: {"nonterminal": self.busy}, backup=self.backup, daemon_reload=lambda _: [0],
            candidate_checks=lambda *_: [], core_act=self.core_act, run=self.unit, show=lambda *_: "active" if self.runs else "failed",
            restore_files=lambda _, root: self.step(lambda: shutil.copy2(root, self.config)), as_user=lambda _, argv: argv,
            rewrite=lambda files, old, new, real=fleet_body.rewrite: self.step(lambda: real(files, old, new)),
            write_operation=lambda op, real=fleet_body.write_operation: self.step(lambda: real(op)),
            verify=lambda _, tag: ((ok := self.runs == tag and tag in self.config.read_text()), [{"check": "serves", "ok": ok}])))
        self.enterContext(mock.patch.object(fleet_body.time, "sleep", lambda _: None))

    def step(self, act):
        if self.left is not None:
            self.left -= 1
            if self.left < 0:
                raise Cut
        return act()

    def backup(self, *_):
        self.backups += 1
        shutil.copy2(self.config, root := self.tmp / f"backup-{self.backups}")
        return root, "ok"

    def unit(self, argv, **_):
        def restart():
            tag = self.config.read_text().split("\n")[0]
            self.runs = None if tag in self.bad or argv[1] == "stop" else tag
        if argv[0] == "systemctl" and argv[1] in ("restart", "stop", "start"):
            self.step(restart)
        return subprocess.CompletedProcess(argv, 0, "", "")

    def core_act(self, _, tag, act, name, *__, archive=None):
        if act == "install":
            (self.releases / name).mkdir(exist_ok=True)
        elif name in self.refuses and (act == "ready") is ("ready" in self.refuses):
            raise fleet_body.Failed("a Topic cannot be read")
        elif act == "use":
            def flip():
                (self.releases / "current").unlink(missing_ok=True)
                if name != "none":
                    (self.releases / "current").symlink_to(name)
            self.step(flip)
            if "after" in self.refuses:
                raise fleet_body.Failed("the answer is lost")
        return {"name": name}

    def main(self, act, number=None):
        """(what is said, exit code) of one act; None where it was cut."""
        spec, out = {**self.spec, "request": f"{act}{number}"}, io.StringIO()
        if act == "update":
            tag = f"gateway-2026.12.01.{number}"
            kit = self.tmp / f"kit-{tag}"
            kit.mkdir(exist_ok=True)
            (kit / "body.json").write_text(json.dumps({**spec, "tag": tag, "core": {"name": f"core-{number}", "sha256": ""}}))
        try:
            with contextlib.redirect_stdout(out):
                code = fleet_body.main([act, str(kit) if act == "update" else json.dumps(spec)])
        except Cut:
            return None
        return json.loads(out.getvalue()) | {"exit": code}

    def now(self):
        """What serves, when no half says other than the rest of it."""
        self.assertEqual(self.runs, self.config.read_text().split("\n")[0])
        core = fleet_body.core_serving(self.spec)
        return int(self.runs[-1]), int(core[-1]) if core else None

    def until_done(self, *act):
        self.left = None
        for _ in range(3):
            if not fleet_body.pending(fleet_body.read_operation()):
                return
            self.main(*act)
        self.fail("it does not end")

    def reset(self):
        fleet_body.OPERATION.unlink(missing_ok=True)
        (self.releases / "current").unlink(missing_ok=True)
        self.runs, self.left = "gateway-2026.12.01.1", None
        self.config.write_text(f"{self.runs}\nset = 1\n")

    def test_there_and_back_to_none(self):
        out = self.main("update", 2)
        self.assertEqual((out["outcome"], self.now(), out["observed"]), ("serving", (2, 2), {"gateway": "gateway-2026.12.01.2", "core": "core-2"}))
        self.main("update", 3)
        self.config.write_text(self.config.read_text() + "set since\n")
        out = self.main("rollback")
        self.assertEqual((out["outcome"], self.now(), out["exit"]), ("went_back", (2, 2), 0))
        self.assertIn("What was written stays", out["scope"])
        self.assertIn("set since", self.config.read_text())
        out = self.main("rollback")  # one update back, and not one more each time it is asked
        self.assertEqual((out["outcome"], self.now()), ("refused", (2, 2)))
        self.reset()
        self.main("update", 2)
        self.assertEqual((self.main("rollback")["outcome"], self.now(), (self.releases / "core-2").is_dir()), ("went_back", (1, None), True))

    def test_a_cut_at_any_step_is_taken_up_by_any_act(self):
        """Of an update and of a rollback: the same act again, the resume that the fleet sends, or the way back."""
        for first, retry, end in ((("update", 2), ("update", 2), (2, 2)), (("update", 2), ("resume",), (2, 2)), (("update", 2), ("rollback",), (1, None)),
                                  (("rollback",), ("rollback",), (1, None)), (("rollback",), ("update", 3), (1, None))):
            cuts = 0
            for steps in range(100):
                self.reset()
                if first[0] == "rollback":
                    self.main("update", 2)
                self.left = steps
                out = self.main(*first)
                if out:
                    break
                cuts += 1
                with self.subTest(first=first, retry=retry, steps=steps):
                    if not fleet_body.pending(fleet_body.read_operation()):  # before its record: nothing changed
                        self.assertEqual(self.now(), (1, None) if first[0] == "update" else (2, 2))
                        continue
                    self.until_done(*retry)
                    self.assertEqual(self.now(), end)
                    if end == (2, 2):
                        self.main("rollback")
                        self.assertEqual(self.now(), (1, None))
            self.assertGreaterEqual(cuts, 6)

    def test_one_half_that_refuses_puts_the_other_back_also_through_a_cut(self):
        self.refuses = {"core-3"}
        for steps in (None, *range(16)):
            with self.subTest(steps=steps):
                self.reset()
                self.main("update", 2)
                self.left = steps
                out = self.main("update", 3)
                if steps is None:
                    self.assertEqual((out["outcome"], out["exit"], out["observed"]["gateway"]), ("core_failed", 1, "gateway-2026.12.01.2"))
                self.until_done("resume")
                self.assertEqual(self.now(), (2, 2))
                self.assertEqual((self.main("rollback")["outcome"], self.now()), ("went_back", (1, None)))  # the way back of before is still there

    def test_what_is_refused_before_leaves_all_as_it_was(self):
        self.refuses = {"ready", "core-2"}
        out = self.main("update", 2)
        self.assertEqual((out["outcome"], self.now(), self.backups), ("core_failed", (1, None), 0))
        self.refuses, self.bad = set(), {"gateway-2026.12.01.2"}
        out = self.main("update", 2)
        self.assertEqual((out["outcome"], self.now(), out["observed"]), ("rolled_back", (1, None), {"gateway": "gateway-2026.12.01.1", "core": None}))
        self.bad, self.busy = set(), 1
        self.assertEqual((self.main("update", 2)["outcome"], self.now()), ("deferred_busy", (1, None)))

    def test_what_cannot_be_put_back_stays_pending_and_says_what_serves(self):
        self.main("update", 2)
        self.refuses = {"core-3"}
        with mock.patch.object(fleet_body, "wait_quiet", lambda *_: {"nonterminal": int(self.runs[-1] == "3")}):  # work came in, and does not end
            out = self.main("update", 3)
            self.assertEqual((out["outcome"], out["exit"], out["observed"]), ("pending", 72, {"gateway": "gateway-2026.12.01.3", "core": "core-2"}))
            self.assertIn("gateway-2026.12.01.3 with core-2", out["reason"])
            self.assertEqual(self.main("resume")["outcome"], "pending")
        self.assertEqual((self.main("resume")["outcome"], self.now()), ("core_failed", (2, 2)))

    def test_what_serves_says_it_and_not_the_answer(self):
        self.refuses = {"after"}
        self.assertEqual((self.main("update", 2)["outcome"], self.now()), ("serving", (2, 2)))
        self.assertEqual((self.main("rollback")["outcome"], self.now()), ("went_back", (1, None)))

    def test_a_going_back_that_does_not_serve_stays(self):
        self.main("update", 2)
        self.bad = {"gateway-2026.12.01.1"}
        self.assertEqual((self.main("rollback")["outcome"], self.now()), ("stayed", (2, 2)))
        self.bad = set()
        self.assertEqual((self.main("rollback")["outcome"], self.now()), ("went_back", (1, None)))

    def test_only_one_goes_on(self):
        with fleet_body.one_at_a_time():
            self.assertTrue(fleet_body.goes_on())
            with mock.patch.object(fleet_body.one_at_a_time, "__defaults__", (0.0,)), \
                    mock.patch.object(fleet_body, "one_at_a_time", lambda real=fleet_body.one_at_a_time: real(0.0)):
                self.assertEqual(self.main("update", 2)["outcome"], "in_progress")
        self.assertFalse(fleet_body.goes_on())
        self.assertEqual(self.now(), (1, None))

    def test_the_last_update_of_a_tool_from_before_can_go_back(self):
        kit = self.tmp / "kit-gateway-2026.12.01.2"
        kit.mkdir()
        now = {"gateway": "gateway-2026.12.01.2", "core": "core-2"}
        for outcome, back in (("rolled_back", None), ("serving", {"gateway": "gateway-2026.12.01.1", "core": "core-2"})):
            (kit / "receipt.json").write_text(json.dumps({"outcome": outcome, "tag": now["gateway"], "before": {"tag": "gateway-2026.12.01.1"}}))
            self.assertEqual(fleet_body.way_back(None, now)[0], back)


class CoreRelease(unittest.TestCase):
    """Packed from this very commit with stand-ins for the programs, installed and used by its own daimon-release."""
    REPO = Path(__file__).resolve().parents[2]

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.home, self.releases = self.tmp / "home", self.tmp / "releases"
        self.home.mkdir()
        self.enterContext(mock.patch.dict(os.environ, {"HOME": str(self.home)}))

    def pack(self, letter, complete=True, repo=REPO, more="", private=()):
        commit, programs = letter * 40, self.tmp / f"bin-{letter}"
        programs.mkdir(exist_ok=True)
        for name in core_release.PROGRAMS:
            (programs / name).write_text(f"#!/bin/sh\necho '{{\"commit\": \"{commit}\"}}'\n{more}")
        out = self.tmp / f"{letter}.tgz"
        digest = core_release.pack(repo, "HEAD", programs, {"commit": commit, "complete": complete}, f"{letter}\n", out, 1, private)
        return core_release.name_of(commit), digest, out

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
        self.assertEqual(core_release.install(self.releases, *one)["installed"], "new")
        self.assertIsNone(core_release.serving(self.releases))
        self.assertIsNone(core_release.use(self.releases, one[0])["before"])
        self.assertEqual(core_release.install(self.releases, *one)["installed"], "already")
        core_release.install(self.releases, *two)
        self.assertEqual(core_release.serving(self.releases), one[0])
        self.assertEqual(core_release.use(self.releases, two[0])["before"], one[0])
        self.assertEqual(core_release.use(self.releases, one[0])["used"], "new")
        self.assertEqual(core_release.use(self.releases, "none"), {"name": None, "used": "new", "before": one[0]})
        self.assertEqual(core_release.use(self.releases, "none")["used"], "already")
        self.assertEqual(core_release.status(self.releases), {"serving": None, "installed": [one[0], two[0]]})
        self.assertEqual(list(self.home.rglob("*")), [])

    def test_none_does_not_leave_a_topic_without_its_release(self):
        name = self.pack("a")[0]
        core_release.install(self.releases, *self.pack("a"))
        core_release.use(self.releases, name)
        self.topic("bin/daimon-claude-adapter")
        for act in (core_release.ready, core_release.use):
            with self.assertRaisesRegex(core_release.Refused, "t1 would have no release"):
                act(self.releases, "none")
        self.assertEqual(core_release.serving(self.releases), name)

    def test_what_is_of_the_body_is_one_in_every_release(self):
        one, two, three = (self.pack(x) for x in "abc")
        core_release.install(self.releases, *one)
        core_release.install(self.releases, *two)
        self.by_hand(one[0], seed="older", only_here="x")
        self.by_hand(two[0], seed="now")
        (self.releases / "current").symlink_to(two[0])
        out = core_release.install(self.releases, *three)
        self.assertEqual(out["own_moved"], [f"{two[0]}/runtime", f"{one[0]}/runtime", f"{two[0]}/seed", f"{one[0]}/seed"])
        self.assertEqual((self.releases / "own/before" / one[0] / "seed/a").read_text(), "older")
        (self.releases / one[0] / "seed/a").write_text("edited")
        (self.releases / two[0] / "seed/new").write_text("new")
        self.assertEqual(core_release.install(self.releases, *three)["own_moved"], [])
        for name in (one[0], two[0], three[0]):
            at = self.releases / name
            self.assertEqual([(at / f).read_text() for f in ("seed/a", "seed/new", "seed/only_here", "runtime/a")], ["edited", "new", "x", "runtime"])
            self.assertEqual(core_release.use(self.releases, name)["name"], name)  # whole for daimon-release too
        shutil.copytree(self.releases / "own/seed", at / "its")
        (at / "seed").unlink()
        (at / "its").rename(at / "seed")
        with self.assertRaisesRegex(core_release.Refused, "not the one of this body"):
            core_release.check(at, three[0])

    def test_the_first_move_cut_at_any_step_leaves_every_release_with_its_files(self):
        one, two = self.pack("a"), self.pack("b")
        core_release.install(self.releases, *one)
        core_release.install(self.releases, *two)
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
        core_release.install(self.releases, *one)
        core_release.use(self.releases, one[0])
        self.topic("seed/t1.md", serves=False)
        with self.assertRaisesRegex(core_release.Refused, "it lacks seed/t1.md, which t1 names"):
            core_release.install(self.releases, *two)
        for act in (core_release.ready, core_release.use):
            self.assertRaises(core_release.Refused, act, self.releases, two[0])
        self.assertEqual(core_release.serving(self.releases), one[0])
        (self.releases / "own/seed/t1.md").write_text("x")
        self.assertEqual(core_release.install(self.releases, *two)["live_files"], 1)
        core_release.use(self.releases, two[0])
        (self.releases / "own/seed/t1.md").unlink()
        self.assertRaises(core_release.Refused, core_release.use, self.releases, one[0])

    def test_what_is_not_whole_or_not_accepted_does_not_come_in(self):
        name, digest, archive = self.pack("a")
        cut = self.tmp / "cut.tgz"
        cut.write_bytes(archive.read_bytes()[:5000])
        for wrong in ((name, digest, cut), (name, core_release.sha256(cut), cut), ("core-bbbbbbbb", digest, archive), self.pack("c", complete=False)):
            with self.assertRaises(core_release.Refused, msg=wrong):
                core_release.install(self.releases, *wrong)
        core_release.install(self.releases, name, digest, archive)
        with open(self.releases / name / "scripts/topic/releases.py", "a") as out:
            out.write("#")
        with self.assertRaisesRegex(core_release.Refused, "not whole: scripts/topic/releases.py"):
            core_release.install(self.releases, name, digest, archive)
        self.assertEqual([p.name for p in self.releases.glob("core-*") if p.is_dir()], [name])

    def test_root_installs_nothing(self):
        with mock.patch.object(os, "geteuid", return_value=0):
            for act in (lambda: core_release.install(self.releases, *self.pack("a")), lambda: core_release.use(self.releases, "core-aaaaaaaa")):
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


class CoreBuild(unittest.TestCase):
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
            core = dd.Core({"releases": f"{tmp}/releases", "packages": str(packages)}, {"repo": str(repo)})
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
