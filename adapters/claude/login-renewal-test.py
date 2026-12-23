#!/usr/bin/env python3
"""login-renewal.py on a temporary pool with a fake Claude CLI and a private tmux server."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("login_renewal", HERE / "login-renewal.py")
renewal = importlib.util.module_from_spec(spec)
spec.loader.exec_module(renewal)
pooler = renewal.pooler

# The fake CLI: `auth status` reads the account record; `auth login` prints a URL, reads one code and
# writes a 30-day login for the account the code stands for (accounts.json beside the script).
FAKE_CLI = r'''#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
config = Path(os.environ["CLAUDE_CONFIG_DIR"])
accounts = json.loads(Path(__file__).with_name("accounts.json").read_text())
def write(path, value):
    tmp = path.with_suffix(".tmp"); tmp.write_text(json.dumps(value)); os.chmod(tmp, 0o600); os.replace(tmp, path)
if sys.argv[1:3] == ["auth", "status"]:
    try:
        email = json.loads((config / ".claude.json").read_text())["oauthAccount"]["emailAddress"]
        json.loads((config / ".credentials.json").read_text())["claudeAiOauth"]
    except Exception:
        print(json.dumps({"loggedIn": False})); sys.exit(1)
    print(json.dumps({"loggedIn": True, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": email}))
elif sys.argv[1:3] == ["auth", "login"]:
    print("Browser didn't open? Use the url below to sign in:\n\nhttps://claude.example/oauth/authorize?fake=1\n")
    code = input("Paste code here if prompted > ").strip()
    if code not in accounts:
        print("Login failed"); sys.exit(1)
    now = time.time()
    write(config / ".credentials.json", {"claudeAiOauth": {"accessToken": "new-access", "refreshToken": "new-refresh",
          "expiresAt": int((now + 8 * 3600) * 1000), "refreshTokenExpiresAt": int((now + 30 * 86400) * 1000)}})
    record = json.loads((config / ".claude.json").read_text())
    record["oauthAccount"] = {"emailAddress": accounts[code]}
    write(config / ".claude.json", record)
    print("Login successful.")
'''


def private_write(path, text):
    fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as out:
        out.write(text)


@unittest.skipUnless(shutil.which("tmux"), "tmux is required")
class LoginRenewalTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        root = Path(self.temporary.name)
        os.chmod(root, 0o700)
        (root / "state").mkdir(mode=0o700)
        cli = root / "bin" / "claude"
        cli.parent.mkdir(mode=0o700)
        cli.write_text(FAKE_CLI.replace("#!/usr/bin/env python3", "#!" + sys.executable, 1))
        cli.chmod(0o700)
        (cli.parent / "accounts.json").write_text(json.dumps({"right-code": "a@example.invalid",
                                                              "wrong-code": "someone@example.invalid"}))
        self.now = time.time()
        accounts = []
        for name, email in (("ai001", "a@example.invalid"), ("ai002", "b@example.invalid")):
            config = root / f"login-{name}.x" / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(config.parent, 0o700)
            private_write(config / ".credentials.json", json.dumps({"claudeAiOauth": {
                "accessToken": "old-access", "refreshToken": "old-refresh",
                "refreshTokenExpiresAt": int((self.now + 3 * 86400) * 1000)}}))
            private_write(config / ".claude.json", json.dumps({"oauthAccount": {"emailAddress": email},
                                                               "numStartups": 7}))
            accounts.append({"email": email, "configurationDirectory": str(config)})
        accounts[1]["drainingAt"], accounts[1]["expiresAt"] = 1900000000, 1900000100
        self.pool_path = root / "pool.json"
        private_write(self.pool_path, json.dumps({"binary": str(cli), "stateDirectory": str(root / "state"),
                                                  "accounts": accounts, "failover": True}))
        self.config = Path(accounts[0]["configurationDirectory"])
        self.before = {n: (self.config / n).read_bytes() for n in (".credentials.json", ".claude.json")}
        self.code = root / "code"

    def tearDown(self):
        for slot in ("slot-1", "slot-2"):
            try:
                renewal.Renewal(self.pool_path, slot).close()
            except Exception:
                pass
        self.temporary.cleanup()

    def entry(self, index=0):
        return json.loads(self.pool_path.read_text())["accounts"][index]

    def run_cli(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = renewal.main([argv[0], str(self.pool_path), *argv[1:]])
        return status, [json.loads(line) for line in out.getvalue().splitlines()], out.getvalue()

    def prepared(self, slot="ai001"):
        status, (result,), _ = self.run_cli("prepare", slot)
        self.assertEqual((status, result["phase"]), (0, "login_waiting"))
        self.assertEqual(result["signInUrl"], "https://claude.example/oauth/authorize?fake=1")
        return result

    def test_renewal_checks_the_account_before_the_slot_serves_again(self):
        self.prepared("ai001")   # the directory's short name finds slot-1
        entry = self.entry()
        self.assertEqual(entry["drainingAt"], entry["expiresAt"])        # out of selection meanwhile
        self.assertLessEqual(entry["expiresAt"], time.time())
        private_write(self.code, "right-code\n")
        status, (result,), text = self.run_cli("finish", "ai001", "--code-file", str(self.code))
        self.assertEqual((status, result["phase"], result["account"]), (0, "renewed", "matches_pool"))
        self.assertGreater(result["endAfter"], result["endBefore"] + 20 * 86400)
        self.assertNotIn("drainingAt", self.entry())                    # back in selection as before
        self.assertNotIn("expiresAt", self.entry())
        for private in ("right-code", "example.invalid", "access", "refresh"):
            self.assertNotIn(private, text)
        state = Path(json.loads(self.pool_path.read_text())["stateDirectory"]) / "renewals" / "slot-1"
        self.assertFalse((state / "credentials.json").exists())        # the old login is not kept
        self.assertEqual(json.loads((self.config / ".claude.json").read_text())["numStartups"], 7)

    def test_another_account_restores_login_and_account_record_before_serving(self):
        self.prepared()
        private_write(self.code, "wrong-code\n")
        status, (result,), text = self.run_cli("finish", "slot-1", "--code-file", str(self.code))
        self.assertEqual((status, result["phase"], result["reason"], result["account"]),
                         (4, "restored", "other_account", "matches_pool"))
        for name, data in self.before.items():
            self.assertEqual((self.config / name).read_bytes(), data)
        self.assertNotIn("expiresAt", self.entry())
        self.assertNotIn("someone", text)

    def test_a_failed_login_restores_everything(self):
        self.prepared()
        private_write(self.code, "unknown-code\n")
        status, (result,), _ = self.run_cli("finish", "slot-1", "--code-file", str(self.code))
        self.assertEqual((status, result["reason"]), (4, "login_not_renewed"))   # the old login is still there
        for name, data in self.before.items():
            self.assertEqual((self.config / name).read_bytes(), data)

    def test_previous_lifetimes_come_back_exactly(self):
        config = Path(self.entry(1)["configurationDirectory"])
        self.prepared("ai002")
        self.assertLessEqual(self.entry(1)["expiresAt"], time.time())
        status, (result,), _ = self.run_cli("restore", "ai002")
        self.assertEqual((status, result["phase"], result["account"]), (0, "restored", "matches_pool"))
        self.assertEqual((self.entry(1)["drainingAt"], self.entry(1)["expiresAt"]), (1900000000, 1900000100))
        self.assertTrue(config.exists())

    def test_refuses_with_a_turn_in_flight_and_keeps_the_slot_out_until_restored(self):
        transcript = self.config / "projects" / "-work" / "session.jsonl"
        transcript.parent.mkdir(parents=True)
        transcript.write_text("{}\n")
        status, (result,), _ = self.run_cli("prepare", "slot-1")
        self.assertEqual((status, result["refused"], result["recentTranscripts"]), (3, "in_flight", 1))
        self.assertLessEqual(self.entry()["expiresAt"], time.time())     # no new work while it moves
        self.assertFalse(renewal.Renewal(self.pool_path, "slot-1").pane_alive())
        old = time.time() - 600
        os.utime(transcript, (old, old))
        self.prepared("slot-1")                                          # resumes once nothing is in flight
        self.run_cli("restore", "slot-1")
        self.assertNotIn("expiresAt", self.entry())
        for name, data in self.before.items():
            self.assertEqual((self.config / name).read_bytes(), data)

    def test_a_second_prepare_while_waiting_is_refused_and_restore_is_repeatable(self):
        self.prepared()
        status, (result,), _ = self.run_cli("prepare", "slot-1")
        self.assertEqual((status, result["refused"]), (3, "renewal_already_waiting"))
        self.assertEqual(self.run_cli("restore", "slot-1")[0], 0)
        self.assertEqual(self.run_cli("restore", "slot-1")[0], 0)
        self.assertFalse(renewal.Renewal(self.pool_path, "slot-1").pane_alive())
        self.assertNotIn("expiresAt", self.entry())

    @unittest.skipUnless(renewal.SECURE_DROP.exists(), "secure-drop skill is not installed")
    def test_the_code_arrives_through_a_secure_drop_and_its_form_is_retired(self):
        drop_spec = importlib.util.spec_from_file_location("secure_drop", renewal.SECURE_DROP)
        drop = importlib.util.module_from_spec(drop_spec)
        drop_spec.loader.exec_module(drop)
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM
        web = Path(self.temporary.name) / "web"
        web.mkdir()
        status, (result,), _ = self.run_cli("prepare", "slot-1", "--web-root", str(web),
                                            "--web-url", "https://drop.example/secure-drop/")
        self.assertEqual(status, 0)
        public = result["formUrl"].removeprefix("https://drop.example/secure-drop/").split("/")[0]
        self.assertTrue((web / public / "index.html").exists())
        state = Path(json.loads(self.pool_path.read_text())["stateDirectory"]) / "renewals" / "slot-1" / "drop"
        request = json.loads((state / "request" / "request.json").read_text())
        key = serialization.load_pem_private_key((state / "request" / "private.pem").read_bytes(), None)
        aes, nonce = AESGCM.generate_key(bit_length=256), os.urandom(12)
        envelope = Path(self.temporary.name) / "secure-drop.encrypted.json"
        envelope.write_bytes(drop.canonical({
            "version": 1, "request": request["request"],
            "wrapped_key": drop.encode(key.public_key().encrypt(aes, drop.OAEP)), "nonce": drop.encode(nonce),
            "ciphertext": drop.encode(AESGCM(aes).encrypt(nonce, drop.canonical({"code": "right-code"}),
                                                          drop.canonical(request)))}))
        status, (result,), text = self.run_cli("finish", "slot-1", "--envelope", str(envelope))
        self.assertEqual((status, result["phase"]), (0, "renewed"))
        self.assertFalse((web / public).exists())
        self.assertFalse((state / "bundle").exists())
        self.assertNotIn("right-code", text)


if __name__ == "__main__":
    unittest.main()
