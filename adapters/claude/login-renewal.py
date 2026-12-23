#!/usr/bin/env python3
"""Renew one Claude pool slot's login in place, reversibly, with the account checked before it serves.

    login-renewal.py list    POOL
    login-renewal.py prepare POOL SLOT [--wait SECONDS] [--web-root DIR --web-url URL] [--secure-drop PATH]
    login-renewal.py finish  POOL SLOT (--envelope FILE | --code-file FILE)
    login-renewal.py restore POOL SLOT
    login-renewal.py status  POOL SLOT

prepare
  1. Takes the slot out of selection with the pool's own lifetimes: `drainingAt`
     and `expiresAt` become now in the pool file (their previous values are kept
     in the renewal state first). No new session, lease, console move or
     refresh-idle run uses the slot from here on; a seat-proxied session pinned
     to it moves to another slot at its next request.
  2. Refuses to go on while anything is in flight in the slot: a transcript in
     the slot written in the last two minutes, or a proxied request leased on it
     in the last two minutes. The slot stays out of selection; run prepare again
     (or with --wait) once they have moved, or restore.
  3. Saves the login (.credentials.json) and the account record (.claude.json)
     together, private, in the renewal state.
  4. With --web-root/--web-url, creates a one-field secure drop for the code
     and publishes its form. Starts `claude auth login --claudeai` for the slot
     in a private tmux server and prints the sign-in URL (and the form URL).

finish
  Feeds the code to the waiting login without printing it, then checks, before
  the slot serves again, that the login is first-party, is the pool entry's
  account (compared, never printed) and ends later than before. Only then are
  the slot's previous lifetimes put back. Otherwise both files are restored
  from the saved copies, then the lifetimes: the slot serves again on its
  previous login, exactly as before.

restore
  Puts back the saved login and account record (if saved), the previous
  lifetimes, stops the login, revokes an unused drop and removes its form.
  Safe to run at any point and more than once.

Output names the slot, states, dates and counts only: never a token, code or account.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("claude_account_pool", HERE / "account-pool.py")
pooler = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pooler)

IN_FLIGHT_SECONDS = 120
LOGIN_SECONDS = 90
SECURE_DROP = Path.home() / ".agents/skills/secure-drop/scripts/secure_drop.py"


class Refused(Exception):
    def __init__(self, code, **detail):
        super().__init__(code)
        self.code, self.detail = code, detail


def say(**value):
    print(json.dumps(value, sort_keys=True))


def private_copy(source, target):
    target = Path(target)
    with open(source, "rb") as file:
        data = file.read()
    fd = os.open(target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    with os.fdopen(fd, "wb") as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())
    return hashlib.sha256(data).hexdigest()


def put_back(saved, live):
    """Atomically replace `live` with the saved private copy (0600, same directory)."""
    live = Path(live)
    fd, temporary = tempfile.mkstemp(dir=live.parent, prefix=".renewal-")
    try:
        with open(saved, "rb") as file, os.fdopen(fd, "wb") as out:
            out.write(file.read())
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o600)
        os.replace(temporary, live)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


def shred(path):
    path = Path(path)
    if path.is_file():
        try:
            size = path.stat().st_size
            with open(path, "r+b") as file:
                file.write(b"\0" * size)
                file.flush()
                os.fsync(file.fileno())
        finally:
            path.unlink(missing_ok=True)


def find_slot(pool_path, name):
    """A slot by its pool name or by its directory's name (`ai002`, `login-ai001.x` or `ai001`)."""
    pool = pooler.named(pooler.load_pool(pool_path))
    found = []
    for index, account in enumerate(pool["accounts"]):
        directory = account["configurationDirectory"]
        names = {account["slot"]}
        if directory:
            folder = Path(directory).parts[-2]
            names |= {folder, folder.split(".")[0], folder.split(".")[0].removeprefix("login-")}
        if name in names:
            found.append((index, account))
    if len(found) != 1:
        raise Refused("unknown_slot" if not found else "ambiguous_slot", slot=name)
    index, account = found[0]
    if account["configurationDirectory"] is None:
        raise Refused("slot_without_directory", slot=account["slot"])
    return pool, index, account


def write_pool(pool_path, change):
    """Change the raw pool file atomically; the result must validate before it replaces the file."""
    path = Path(pool_path)
    raw = json.loads(pooler.private_file(path))
    change(raw)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".pool-")
    try:
        with os.fdopen(fd, "w") as out:
            json.dump(raw, out, indent=1)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o600)
        pooler.load_pool(temporary)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


def set_lifetimes(pool_path, index, directory, lifetimes):
    def change(raw):
        entry = raw["accounts"][index]
        if entry["configurationDirectory"] != directory:
            raise Refused("pool_changed")
        for field in ("drainingAt", "expiresAt"):
            entry.pop(field, None)
            if lifetimes.get(field) is not None:
                entry[field] = lifetimes[field]
    write_pool(pool_path, change)


class Renewal:
    def __init__(self, pool_path, slot):
        self.pool_path = str(Path(pool_path).resolve())
        self.pool, self.index, self.account = find_slot(self.pool_path, slot)
        self.slot = self.account["slot"]
        self.config = Path(self.account["configurationDirectory"])
        root = Path(self.pool["stateDirectory"]) / "renewals"
        root.mkdir(mode=0o700, exist_ok=True)
        self.root = root / self.slot
        self.socket = f"renew-{self.slot}-" + hashlib.sha256(str(root).encode()).hexdigest()[:8]

    # --- state ---------------------------------------------------------------
    def state(self):
        path = self.root / "state.json"
        return json.loads(pooler.private_file(path, limit=65536)) if path.exists() else None

    def save(self, state):
        self.root.mkdir(mode=0o700, exist_ok=True)
        fd, temporary = tempfile.mkstemp(dir=self.root, prefix=".state-")
        with os.fdopen(fd, "w") as out:
            json.dump(state, out, indent=1)
        os.chmod(temporary, 0o600)
        os.replace(temporary, self.root / "state.json")

    # --- readings ------------------------------------------------------------
    def in_flight(self, now):
        since = now - IN_FLIGHT_SECONDS
        transcripts = 0
        projects = self.config / "projects"
        for directory, _, files in os.walk(projects):
            for name in files:
                if name.endswith(".jsonl"):
                    try:
                        if os.stat(os.path.join(directory, name)).st_mtime > since:
                            transcripts += 1
                    except OSError:
                        pass
        with pooler.closing(pooler.database(self.pool)) as db:
            leased = db.execute("SELECT COUNT(*) FROM leases WHERE email=? AND last>?",
                                (self.account["email"], since)).fetchone()[0]
        return {"recentTranscripts": transcripts, "recentProxyRequests": leased, "idleProcesses": self.processes()}

    def processes(self):
        """Claude processes started for this slot's directory (informational: idle consoles hold no turn)."""
        count, me = 0, os.getpid()
        target = f"CLAUDE_CONFIG_DIR={self.config}".encode()
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit() or int(entry.name) == me:
                continue
            try:
                if target in (entry / "environ").read_bytes().split(b"\0"):
                    count += 1
            except OSError:
                pass
        return count

    def login_end(self):
        return pooler.login_end(self.config)

    def tmux(self, *args, check=True, input=None):
        return subprocess.run(["tmux", "-L", self.socket, *args], check=check, capture_output=True,
                              input=input, timeout=20)

    def close(self):
        """Stop the waiting login and its private tmux server, leaving no socket behind."""
        self.tmux("kill-server", check=False)
        socket = Path(os.environ.get("TMUX_TMPDIR", "/tmp")) / f"tmux-{os.getuid()}" / self.socket
        if socket.is_socket():
            socket.unlink(missing_ok=True)

    def pane_alive(self):
        return self.tmux("has-session", "-t", "login", check=False).returncode == 0

    # --- commands ------------------------------------------------------------
    def prepare(self, wait=0, web_root=None, web_url=None, secure_drop=SECURE_DROP):
        state = self.state()
        if state and state["phase"] in ("login_waiting",):
            raise Refused("renewal_already_waiting", slot=self.slot)
        now = int(time.time())
        if not state or state["phase"] in ("restored", "renewed"):
            if self.root.exists():
                shutil.rmtree(self.root)
            state = {"slot": self.slot, "index": self.index, "configurationDirectory": str(self.config),
                     "phase": "out_of_selection", "startedAt": now,
                     "lifetimes": {f: self.account.get(f) for f in ("drainingAt", "expiresAt")},
                     "endBefore": self.login_end()}
            self.save(state)                       # previous lifetimes are kept before the pool changes
            set_lifetimes(self.pool_path, self.index, str(self.config),
                          {"drainingAt": now, "expiresAt": now})
        deadline = time.time() + max(0, wait)
        while True:
            flight = self.in_flight(int(time.time()))
            if not flight["recentTranscripts"] and not flight["recentProxyRequests"]:
                break
            if time.time() >= deadline:
                raise Refused("in_flight", slot=self.slot, phase="out_of_selection", **flight)
            time.sleep(10)
        for name, saved in ((".credentials.json", "credentials.json"), (".claude.json", "account-record.json")):
            if not (self.root / saved).exists():
                if not (self.config / name).exists():
                    raise Refused("nothing_to_save", slot=self.slot, file=name)
                state.setdefault("digests", {})[saved] = private_copy(self.config / name, self.root / saved)
        state["phase"] = "saved"
        self.save(state)
        form = None
        if web_root and web_url:
            form = self.make_drop(state, Path(web_root), web_url.rstrip("/"), Path(secure_drop))
        self.close()
        env = {"HOME": str(Path.home()), "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
               "CLAUDE_CONFIG_DIR": str(self.config), "DISABLE_AUTOUPDATER": "1", "BROWSER": "true",
               "TERM": "xterm-256color"}
        self.tmux("new-session", "-d", "-s", "login", "-x", "400", "-y", "50", "--",
                  "env", "-i", *[f"{k}={v}" for k, v in env.items()], self.pool["binary"], "auth", "login",
                  "--claudeai")
        url = None
        for _ in range(30):
            text = self.tmux("capture-pane", "-p", "-J", "-t", "login", check=False).stdout.decode(errors="replace")
            found = [w for w in text.split() if w.startswith("https://")]
            if found:
                url = found[0]
                break
            time.sleep(0.5)
        state["phase"] = "login_waiting"
        self.save(state)
        return {"slot": self.slot, "phase": "login_waiting", "signInUrl": url, "formUrl": form,
                "endBefore": state["endBefore"]}

    def make_drop(self, state, web_root, web_url, secure_drop):
        drop = self.root / "drop"
        drop.mkdir(mode=0o700)
        schema = {"recipient": "CompAII (ITACA)", "purpose": f"Claude pool login code: {self.slot}",
                  "fields": [{"name": "code", "label": f"Código de Claude para {self.slot}", "kind": "secret"}]}
        (drop / "schema.json").write_text(json.dumps(schema))
        subprocess.run([sys.executable, str(secure_drop), "create", "--schema", str(drop / "schema.json"),
                        "--state", str(drop / "request"), "--output", str(drop / "index.html")],
                       check=True, capture_output=True, timeout=60)
        public = str(uuid.uuid4())
        target = web_root / public
        sudo = [] if os.access(web_root, os.W_OK) else ["sudo", "-n"]
        subprocess.run([*sudo, "install", "-d", "-m", "755", str(target)], check=True, timeout=20)
        subprocess.run([*sudo, "install", "-m", "644", str(drop / "index.html"), str(target / "index.html")],
                       check=True, timeout=20)
        state["drop"] = {"secureDrop": str(secure_drop), "public": str(target), "url": f"{web_url}/{public}/index.html"}
        self.save(state)
        return state["drop"]["url"]

    def finish(self, envelope=None, code_file=None):
        state = self.state()
        if not state or state["phase"] != "login_waiting":
            raise Refused("no_waiting_login", slot=self.slot, phase=state and state["phase"])
        if not self.pane_alive():
            return self.restore(reason="login_not_waiting")
        bundle = None
        if envelope:
            drop = state.get("drop")
            if not drop:
                raise Refused("no_drop_prepared", slot=self.slot)
            bundle = self.root / "drop" / "bundle"
            subprocess.run([sys.executable, drop["secureDrop"], "accept", "--state", str(self.root / "drop" / "request"),
                            "--envelope", str(envelope), "--destination", str(bundle)],
                           check=True, capture_output=True, timeout=60)
            code_file = bundle / "code"
        try:
            with open(code_file, "rb") as file:
                code = file.read().strip()
            self.tmux("load-buffer", "-b", "code", "-", input=code)
            self.tmux("paste-buffer", "-d", "-b", "code", "-t", "login")
            self.tmux("send-keys", "-t", "login", "Enter")
        finally:
            code = None
            if bundle is not None:
                shred(bundle / "code")
                shutil.rmtree(bundle, ignore_errors=True)
        deadline = time.time() + LOGIN_SECONDS
        before = state["endBefore"]
        while time.time() < deadline and self.pane_alive():
            time.sleep(1)
        self.close()
        self.retire_form(state)
        # The account is checked before the slot serves again.
        auth = pooler.auth_status(self.pool["binary"], str(self.config), str(Path.home()), str(Path.home()))
        end = self.login_end()
        if not pooler.first_party(auth):
            return self.restore(reason="login_missing")
        if auth.get("email") != self.account["email"]:
            return self.restore(reason="other_account")
        if end is None or (before is not None and end <= before):
            return self.restore(reason="login_not_renewed")
        set_lifetimes(self.pool_path, self.index, str(self.config), state["lifetimes"])
        for saved in ("credentials.json", "account-record.json"):
            shred(self.root / saved)
        state.update(phase="renewed", finishedAt=int(time.time()), endAfter=end)
        self.save(state)
        return {"slot": self.slot, "phase": "renewed", "account": "matches_pool",
                "endBefore": before, "endAfter": end, "daysLeft": round((end - time.time()) / 86400, 1)}

    def retire_form(self, state):
        drop = state.get("drop")
        if not drop:
            return
        request = self.root / "drop" / "request"
        if request.exists() and not (request / "accepted.json").exists() and not (request / "revoked").exists():
            subprocess.run([sys.executable, drop["secureDrop"], "revoke", "--state", str(request)],
                           check=False, capture_output=True, timeout=60)
        public = Path(drop["public"])
        if public.exists():
            sudo = [] if os.access(public.parent, os.W_OK) else ["sudo", "-n"]
            subprocess.run([*sudo, "rm", "-r", "--", str(public)], check=False, timeout=20)

    def restore(self, reason="requested"):
        state = self.state()
        if not state:
            raise Refused("no_renewal", slot=self.slot)
        self.close()
        self.retire_form(state)
        put = []
        for name, saved in ((".credentials.json", "credentials.json"), (".claude.json", "account-record.json")):
            if (self.root / saved).exists():
                put_back(self.root / saved, self.config / name)
                put.append(name)
        if state["phase"] != "renewed":
            set_lifetimes(self.pool_path, self.index, str(self.config), state["lifetimes"])
        account = None
        if put:
            auth = pooler.auth_status(self.pool["binary"], str(self.config), str(Path.home()), str(Path.home()))
            account = "matches_pool" if pooler.first_party(auth) and auth.get("email") == self.account["email"] \
                else "differs"
        state.update(phase="restored", restoredAt=int(time.time()), reason=reason)
        self.save(state)
        return {"slot": self.slot, "phase": "restored", "reason": reason, "restoredFiles": put,
                "account": account, "end": self.login_end(), "serving": True}

    def status(self):
        state = self.state() or {"phase": "none"}
        now = int(time.time())
        return {"slot": self.slot, "phase": state["phase"], "reason": state.get("reason"),
                "loginEnd": pooler.login_status(self.account, now),
                "outOfSelection": not pooler.eligible(self.account, now, True),
                "loginWaiting": self.pane_alive(), **self.in_flight(now)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    listing = sub.add_parser("list")
    listing.add_argument("pool")
    for name in ("prepare", "finish", "restore", "status"):
        p = sub.add_parser(name)
        p.add_argument("pool")
        p.add_argument("slot")
        if name == "prepare":
            p.add_argument("--wait", type=int, default=0)
            p.add_argument("--web-root")
            p.add_argument("--web-url")
            p.add_argument("--secure-drop", default=str(SECURE_DROP))
        if name == "finish":
            source = p.add_mutually_exclusive_group(required=True)
            source.add_argument("--envelope")
            source.add_argument("--code-file")
    args = parser.parse_args(argv)
    try:
        if args.command == "list":
            pool = pooler.named(pooler.load_pool(args.pool))
            now = int(time.time())
            for account in pool["accounts"]:
                directory = account["configurationDirectory"]
                say(slot=account["slot"], directory=Path(directory).parts[-2] if directory else None,
                    loginEnd=pooler.login_status(account, now) if directory else None,
                    inSelection=pooler.eligible(account, now, True))
            return 0
        renewal = Renewal(args.pool, args.slot)
        if args.command == "prepare":
            if bool(args.web_root) != bool(args.web_url):
                parser.error("--web-root and --web-url go together")
            result = renewal.prepare(args.wait, args.web_root, args.web_url, args.secure_drop)
        elif args.command == "finish":
            result = renewal.finish(args.envelope, args.code_file)
        elif args.command == "restore":
            result = renewal.restore()
        else:
            result = renewal.status()
        say(**result)
        return 0 if result.get("phase") in ("login_waiting", "renewed", "none", "out_of_selection", "saved") \
            or args.command in ("restore", "status") else 4
    except Refused as refused:
        say(refused=refused.code, **refused.detail)
        return 3


if __name__ == "__main__":
    sys.exit(main())
