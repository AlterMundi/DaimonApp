#!/usr/bin/env python3
"""The package of the Daimon core: packing it, putting it beside the releases that serve, and going to one or back.

  core_release.py install RELEASES GATEWAYS NAME SHA256 < NAME.tgz   put it beside the others, whole and checked; what serves stays
  core_release.py ready RELEASES GATEWAYS NAME|none     whether NAME could serve now; read only
  core_release.py use RELEASES GATEWAYS NAME|none       `daimon-release use`; the way back is the same with the one before, or `none`
  core_release.py under RELEASES GATEWAYS TAG           whether the Gateway TAG carries every release that a Topic here follows or runs
  core_release.py lock RELEASES GATEWAYS                the place of the lock of all of these is made
  core_release.py status RELEASES GATEWAYS              what is there, what serves, and what each release still has

GATEWAYS is the folder of the releases of the Gateway in this body. A new core with an earlier Gateway is the one state that never is: the
core goes up after the Gateway, which `daimon-release use` asks for itself, and the Gateway goes down after the core, which `under` tells.
One act at a time chooses a core or the Gateway of a body, from its first look to its last effect (`choosing`).

One installer for every body: daimon_deploy.py runs it here and fleet_body.py runs it inside a fleet body, always as the user whose Topics
follow RELEASES/current (scripts/topic/releases.py) and never as root. It moves no conversation, writes no entry and starts no unit: with
no Topic on the core nothing reads what it installs.

A package is NAME/ (core-COMMIT8) with only what its commit has, read from git, and its programs. What a body has of its own and is of no
commit (HOST_OWN: the seeds of its Topics, a runtime put there by hand) is never packed. It is in one place, RELEASES/own, and every release
reaches it by a link where it always was: what is put or changed there is the same for the release that serves and for those before.
Standard library only.
"""
from __future__ import annotations

import contextlib
import ctypes
import datetime
import fcntl
import fnmatch
import gzip
import hashlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zlib
from pathlib import Path

NAME_RE = re.compile(r"^core-[0-9a-f]{8}$")
RECORD = "v1-acceptance-record.json"
SUMS = "release.sha256"
HOST_OWN = ("runtime", "seed")
OWN = "own"  # RELEASES/own/{runtime,seed}: the one place of HOST_OWN
NONE = "none"  # in place of a name: that none serves
PROGRAMS = ("daimon-entry", "daimon-engine-flag", "daimon-claude-adapter", "daimon-codex-adapter", "daimon-acp-adapter",
            "daimon-agy-sdk-adapter", "daimon-reference-adapter")
# Files of the tree, beside those of scripts/topic/release-files.txt: {path in the tree: path in the package}.
LISTED = "scripts/topic/release-files.txt"
FILES = {"scripts/core/dmk_curate_mcp.py": "scripts/dmk_curate_mcp.py", "scripts/m5/telegram_relay.py": "scripts/telegram_relay.py",
         **{f: f for f in ("scripts/core_handoff_seed.py", "scripts/core_native_transcript.py", "scripts/harness_identity_appendix.py",
                           "adapters/claude/account-pool.py", "adapters/claude-contract/agent-sdk-bridge.mjs")}}
IDENTITIES = "adapters/*/identity-first/*"
TOPIC = Path(__file__).resolve().parents[2] / "scripts/topic"  # of this very release of the tool


class Refused(Exception):
    """What was asked was not done, and why. What serves is what `serving` says."""


class Busy(Refused):
    code = 73  # EXIT_LOCKED of daimon_deploy.py


def sha256(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def name_of(commit):
    return f"core-{commit[:8]}"


def serving(releases):
    """The release that `current` names, or None."""
    link = Path(releases) / "current"
    return link.resolve().name if link.exists() else None


# ---------------------------------------------------------------- packing

def git(repo, *args, input=None):
    done = subprocess.run(["git", "-C", str(repo), *args], input=input, capture_output=True, timeout=300)
    if done.returncode:
        raise Refused(f"git {args[0]}: {done.stderr.decode(errors='replace').strip()[-300:]}")
    return done.stdout


def tree_files(repo, commit):
    """{path in the package: (path in COMMIT, whether it is a program)} of what a release takes. Of the commit, and never of a disk: a checkout
    can have files that git ignores."""
    there = {}
    for line in git(repo, "ls-tree", "-r", "-z", commit).decode().split("\0")[:-1]:
        about, path = line.split("\t", 1)
        there[path] = about.split()[0]
    found = {to: of for of, to in FILES.items()}
    found.update((n, n) for n in git(repo, "show", f"{commit}:{LISTED}").decode().split() if n != RECORD)
    found.update((p, p) for p in there if fnmatch.fnmatchcase(p, IDENTITIES))
    if gone := sorted(of for of in found.values() if there.get(of) not in ("100644", "100755")):
        raise Refused(f"{commit[:8]} lacks files of the package: {', '.join(gone)}")
    return {to: (of, there[of] == "100755") for to, of in found.items()}


def pack(repo, commit, programs, record, version, out, when, private=()):
    """OUT, a tar.gz of the release: the same bytes for the same content. PROGRAMS is the folder of the built ones; RECORD its acceptance. A
    program with one of PRIVATE in it, the folders of who built it, is refused."""
    content = {to: (git(repo, "show", f"{commit}:{of}"), program) for to, (of, program) in tree_files(repo, commit).items()}
    for name, where in ((p, str(w)) for p in PROGRAMS for w in private):
        if where.encode() in (Path(programs) / name).read_bytes():
            raise Refused(f"{name} has {where} in it, which is of the host that built it")
    content.update((f"bin/{p}", ((Path(programs) / p).read_bytes(), True)) for p in PROGRAMS)
    content[RECORD] = (json.dumps(record, indent=1).encode() + b"\n", False)
    content["VERSION"] = (version.encode(), False)
    sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, (data, _) in sorted(content.items()))
    content[SUMS] = (sums.encode(), False)
    top, out = name_of(record["commit"]), Path(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    part = out.with_name(out.name + ".part")
    with open(part, "wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as zipped, \
            tarfile.open(fileobj=zipped, mode="w", format=tarfile.PAX_FORMAT) as archive:
        for name, (data, program) in sorted(content.items()):
            info = tarfile.TarInfo(f"{top}/{name}")
            info.size, info.mode, info.mtime = len(data), 0o755 if program else 0o644, when
            archive.addfile(info, io.BytesIO(data))
    part.replace(out)
    return sha256(out)


# ---------------------------------------------------------------- checking

def listed(at):
    """{name: digest} of SUMS."""
    return {name: digest for digest, name in (line.split("  ", 1) for line in (at / SUMS).read_text().splitlines())}


def check(at, name):
    """Refuses a release that is not whole, not accepted, or of another commit than its name says. Its commit."""
    try:
        sums = listed(at)
        there = {str(p.relative_to(at)) for p in at.rglob("*") if (p.is_file() or p.is_symlink()) and "__pycache__" not in p.parts}
        if apart := [own for own in HOST_OWN if not (at / own).is_symlink() or os.readlink(at / own) != f"../{OWN}/{own}"]:
            raise Refused(f"{apart[0]}/ of {name} is not the one of this body, {OWN}/{apart[0]}: an install of any release puts that right")
        wrong = sorted((there - set(HOST_OWN) - {SUMS}) ^ set(sums)) or sorted(n for n, digest in sums.items() if sha256(at / n) != digest)
        if wrong:
            raise Refused(f"{name} is not whole: {', '.join(wrong[:5])}")
        record = json.loads((at / RECORD).read_text())
        built = json.loads(subprocess.run([str(at / "bin/daimon-engine-flag"), "acceptance"], capture_output=True, text=True,
                                          timeout=60, check=True).stdout)["commit"]
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        raise Refused(f"{name} cannot be checked: {type(error).__name__}: {error}") from error
    if record.get("complete") is not True or record.get("commit") != built or name_of(built) != name:
        raise Refused(f"{name} is not accepted: its programs are of {built}, and its record is of {record.get('commit')}"
                      f"{'' if record.get('complete') is True else ' and not whole'}")
    return built


def topics_of(program, releases):
    """PROGRAM, a releases.py, which knows the Topics of this user, over RELEASES."""
    releases, was_env = str(Path(releases).resolve()), os.environ.get("DAIMON_CORE_RELEASES")
    os.environ["DAIMON_CORE_RELEASES"] = releases
    try:
        spec = importlib.util.spec_from_file_location("releases_of", program)
        of = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(of)
        return of
    finally:
        os.environ.pop("DAIMON_CORE_RELEASES") if was_env is None else os.environ.update(DAIMON_CORE_RELEASES=was_env)


def named_files(package, releases):
    """Refuses PACKAGE when it lacks a file that a Topic of this user names (its entry, its lists of servers, its units, the opener's), as it
    will be named once the Topic follows `current`. Read only, with the package's own releases.py. How many live files were read."""
    releases, of = str(Path(releases).resolve()), topics_of(Path(package) / "scripts/topic/releases.py", releases)
    marked = re.compile(r"\{release\}/([^\s\"\\,:;']+)")
    here = re.compile(re.escape(releases) + r"/([^/\s\"]+)/([^\s\"\\,:;']+)")
    named, was, read, wrong = {}, {}, 0, []
    for entry in sorted(of.STATE.glob("daimon-*/entry.json")):
        at, name = entry.parent, entry.parent.name.removeprefix("daimon-")
        if "conversation" not in json.loads(entry.read_text()):
            continue  # no Topic
        for path in of.files(name, at):
            text, read = path.read_text(), read + 1
            after = of.follows(name, text)
            wrong += [f"{path} would still name {m[1]}" for m in here.finditer(after) if m[1] != "current"][:1]
            for file in marked.findall(after) + [m[2] for m in here.finditer(after)]:
                named.setdefault(file, set()).add(name)
            was.update((m[2], Path(releases, m[1], m[2])) for m in here.finditer(text))
    if (of.UNITS / "daimon-open-topic.service").exists():
        named.setdefault("scripts/topic/open_topic.py", set()).add("the opener")
    for file, who in sorted(named.items()):
        there, before = Path(package) / file, was.get(file)
        if not there.is_file():
            wrong.append(f"it lacks {file}, which {', '.join(sorted(who))} names")
        elif before and os.access(before, os.X_OK) and not os.access(there, os.X_OK):
            wrong.append(f"{file} is not a program any more")
    if read and not named:
        wrong.append("no live file names a release, which cannot be")
    if wrong:
        raise Refused("; ".join(wrong[:10]))
    return read


# ---------------------------------------------------------------- acts

@contextlib.contextmanager
def _one_at_a_time(releases):
    with open(releases / ".install.lock", "a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Refused(f"another install goes on in {releases}") from None
        yield


def _extract(archive, name, digest, into):
    """The release of ARCHIVE in INTO, whose digest and content were checked, with its links to what is of this body."""
    if (got := sha256(archive)) != digest:
        raise Refused(f"what arrived of {name} is not what was sent: its digest is {got[:12]}, not {digest[:12]}")
    try:
        with tarfile.open(archive, "r:gz") as tar:
            members = tar.getmembers()
            if bad := [m.name for m in members if not m.isreg() or not m.name.startswith(f"{name}/")]:
                raise Refused(f"the package of {name} has what is not a file of it: {bad[0]}")
            for member in members:  # the modes of the package, whatever the umask here
                tar.extract(member, into, filter="data")
                os.chmod(into / member.name, member.mode & 0o755)
    except (OSError, EOFError, zlib.error, tarfile.TarError) as error:
        raise Refused(f"the package of {name} does not open: {type(error).__name__}: {error}") from error
    at = into / name
    if own := [n for n in HOST_OWN if (at / n).exists()]:
        raise Refused(f"the package of {name} brings {own[0]}/, which is of each body")
    for own in HOST_OWN:
        (at / own).symlink_to(f"../{OWN}/{own}")
    check(at, name)
    return at


def _exchange(one, other):
    """The two paths, each in the place of the other, at once: whoever reads finds one or the other, and never nothing."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renameat2(-100, os.fsencode(one), -100, os.fsencode(other), 2):  # AT_FDCWD, RENAME_EXCHANGE
        code = ctypes.get_errno()
        raise Refused(f"{one} cannot be exchanged for a link in one act: {os.strerror(code)}")


def share(releases):
    """HOST_OWN of every release here in the one place, with a link where each was. The folder of the release that serves is that place from now
    on. Of another release, the files that it lacks are put in it, so that release finds all that it named; what differs is of the one that
    serves, and the other folder is kept whole in own/before/RELEASE. Their digests leave release.sha256: what is of the body changes, and the
    release is whole all the same. Again, or after a cut, it does what is left. Which folders it took."""
    place, first, took = releases / OWN, serving(releases), []
    there = sorted((p for p in releases.iterdir() if NAME_RE.match(p.name) and p.is_dir() and not p.is_symlink()),
                   key=lambda p: (p.name != first, -p.stat().st_mtime))
    place.mkdir(mode=0o700, exist_ok=True)
    for own in HOST_OWN:
        for at in (p / own for p in there):
            if at.is_symlink() or not at.exists():
                continue
            sums = at.parent / SUMS
            lines = sums.read_text().splitlines(keepends=True) if sums.exists() else []
            if (others := [line for line in lines if not line.partition("  ")[2].startswith(f"{own}/")]) != lines:
                new = place / f".{SUMS}.new"
                new.write_text("".join(others))
                shutil.copymode(sums, new)
                new.replace(sums)
            to = place / own
            if to.is_dir():
                for path in sorted(p for p in at.rglob("*") if p.is_file() and "__pycache__" not in p.parts):
                    if not os.path.lexists(missing := to / path.relative_to(at)):
                        missing.parent.mkdir(parents=True, exist_ok=True)
                        (part := place / ".part").unlink(missing_ok=True)
                        shutil.copy2(path, part)
                        with contextlib.suppress(FileExistsError):  # what somebody put there by now is newer, and stays
                            os.link(part, missing)
                        part.unlink()
                to = place / "before" / at.parent.name / own
                to.parent.mkdir(parents=True, exist_ok=True)
            if not to.is_symlink():
                to.symlink_to(f"../{OWN}/{own}")
            _exchange(at, to)
            took.append(f"{at.parent.name}/{own}")
        if (place / own).is_symlink():  # of a cut, where there is no folder to put there any more
            (place / own).unlink()
        (place / own).mkdir(exist_ok=True)
        for at in (p / own for p in there):
            if not at.is_symlink():
                at.symlink_to(f"../{OWN}/{own}")
    return took


def _name(name):
    if not NAME_RE.match(name):
        raise Refused(f"{name!r} is no name of a core release")


@contextlib.contextmanager
def choosing(releases):
    """The one lock of whoever chooses a core or the Gateway here (scripts/topic/releases.py `alone`), whose number is yielded. Within it, the same
    asked again by this process or by a child that was given the file (`pass_fds`) is within it too."""
    of = topics_of(TOPIC / "releases.py", releases)
    try:
        lock = of.alone()
    except OSError as error:
        raise (Busy if type(error) is of.Busy else Refused)(str(error)) from None
    if os.environ.get(of.LOCK_FD):
        yield lock.fileno()
        return
    os.environ[of.LOCK_FD] = str(lock.fileno())
    try:
        leave_command(of, Path(releases) / "use.lock")
        yield lock.fileno()
    finally:
        del os.environ[of.LOCK_FD]
        lock.close()


def leave_command(of, place):
    """PLACE has the `daimon-release` of this tool, the newest that is installed: what a person uses with no tool, whatever `current` is."""
    if all((at := place / "scripts/topic" / n).is_file() and at.read_bytes() == (TOPIC / n).read_bytes() for n in ("daimon-release", "releases.py")):
        return
    shutil.rmtree(new := place / ".scripts.new", ignore_errors=True)
    of.command(new)
    if (place / "scripts").exists():
        _exchange(new / "scripts", place / "scripts")
    else:
        (new / "scripts").rename(place / "scripts")
    shutil.rmtree(new)


def beside(releases, gateways):
    """RELEASES/gateway, by which `daimon-release use` finds the Gateway of this body."""
    link = releases / "gateway"
    if gateways and (not link.is_symlink() or os.readlink(link) != str(gateways)):
        (new := releases / ".gateway.new").unlink(missing_ok=True)
        new.symlink_to(gateways)
        new.replace(link)


def install(releases, gateways, name, digest, archive):
    """Puts the package beside the releases of this user. Nothing that runs changes. Again, it checks what is there, and reads no package. It says why it could not
    serve yet, which is no failure: the Gateway goes up first."""
    releases = Path(releases)
    if os.geteuid() == 0:
        raise Refused("the core is installed by the user whose Topics follow it, not by root")
    _name(name)
    releases.mkdir(mode=0o700, parents=True, exist_ok=True)
    with _one_at_a_time(releases), tempfile.TemporaryDirectory(prefix=".installing-", dir=releases) as tmp:
        beside(releases, gateways)
        dest, was = releases / name, "already"
        at = None if dest.exists() else _extract(archive, name, digest, Path(tmp))
        took = share(releases)
        if at:
            subprocess.run(["sync", "-f", str(at)], check=False)
            at.rename(dest)
            was = "new"
            with open(releases / "deploy-log.txt", "a") as log:
                log.write(f"{datetime.datetime.now(datetime.timezone.utc):%Y-%m-%dT%H:%M:%SZ} installed {name}, not serving\n")
        check(dest, name)
        out = {"name": name, "installed": was, "own_moved": took, "waits": None}
        try:
            ready(releases, name)
        except Refused as why:
            out["waits"] = str(why)
        return out


def ready(releases, name):
    """Refuses what could not serve in this body now: a release that is not whole, or lacks a file that a Topic names, or that the Gateway does
    not carry; or that none serves, where there is a Topic."""
    releases, of = Path(releases), topics_of(TOPIC / "releases.py", releases)
    if name == NONE:
        if topics := [n for n, _ in of.topics()]:
            raise Refused(f"{', '.join(topics)} would have no release to follow")
        return {"name": None, "live_files": 0}
    _name(name)
    if not (releases / name).is_dir():
        raise Refused(f"{name} is not installed in {releases}")
    check(releases / name, name)
    files = named_files(releases / name, releases)
    if why := of.past_the_gateway(name):
        raise Refused(why)
    return {"name": name, "live_files": files}


def _release(releases, *args, lock=None):
    """daimon-release of this release of the tool, and not of the one that serves, which can be from before a rule of now."""
    return subprocess.run([sys.executable, "-B", str(TOPIC / "daimon-release"), *args], capture_output=True, text=True, pass_fds=(lock,) if lock else (),
                          env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "DAIMON_CORE_RELEASES": str(Path(releases).resolve())})


def use(releases, gateways, name):
    """`daimon-release use NAME`, once NAME is ready. What serves after it says whether it was done."""
    releases = Path(releases)
    if os.geteuid() == 0:
        raise Refused("what serves is chosen by the user whose Topics follow it, not by root")
    with choosing(releases) as lock:
        beside(releases, gateways)
        before = serving(releases)
        if (before or NONE) == name:
            return {"name": before, "used": "already", "before": before}
        ready(releases, name)
        done = _release(releases, "use", name, lock=lock)
        said = (done.stdout + done.stderr).strip()[-2000:]
        if (serving(releases) or NONE) != name:
            raise Refused(said or f"daimon-release ended with {done.returncode}")
        return {"name": serving(releases), "used": "new", "before": before, "said": said}


UNKNOWN = "what it runs is not known"


def runs(releases):
    """{release: the Topics that run it, or that can start it by themselves}, and `current` in its place; under UNKNOWN those of which that cannot be
    said now. A Topic runs one release and can go back to the one that opened there last, or try again the one that is being tried: all of them count.
    One that is down starts by the start-topic of `current`: where that one asks what the Gateway carries, it starts none past it, and counts for
    nothing."""
    releases, now = Path(releases), serving(releases)
    found = {now: []} if now else {}
    of = topics_of(TOPIC / "releases.py", releases)
    known = dict(of.topics())
    # Also one that opens for the first time now, which no list has: its unit runs.
    topics = [(at.name.removeprefix("daimon-"), at) for at in (p.parent for p in sorted(of.STATE.glob("daimon-*/entry.json")))]
    asks = now and "past_the_gateway" in (releases / now / "scripts/topic/start-topic").read_text()
    states = {name: of.state(at.name) for name, at in topics}  # first: one that starts after this reads GATEWAYS/next
    topics, said = [(name, at) for name, at in topics if name in known or states[name] != "down"], {}
    if set(states.values()) - {"down"}:
        done = _release(releases, "status", "--json")
        try:
            said = {t["topic"]: t.get("running") for t in json.loads(done.stdout)["topics"]}
        except (ValueError, KeyError):
            raise Refused(f"what the Topics run is not known: {(done.stderr or done.stdout).strip()[-300:]}") from None
    for name, at in topics:
        if states[name] == "down" and asks and not any(of.pinned(p.read_text()) for p in of.files(name, at)):
            continue
        try:
            kept = of.record(at)
            can = {said.get(name), kept.get("opened"), kept.get("ran"), (kept.get("trying") or {}).get("release")}
            can |= {of.pinned(p.read_text()) for p in of.files(name, at)}
        except (OSError, ValueError, AttributeError):
            can = {UNKNOWN}
        if states[name] != "down" and not said.get(name):
            can.add(UNKNOWN)
        for release in can - {None}:
            found.setdefault(release, []).append(name)
    return found


def under(releases, gateways, tag):
    """Refuses while there is a release here that the Gateway TAG does not carry. Whoever asks holds `choosing` until TAG serves, and wrote TAG in
    GATEWAYS/next before."""
    releases = Path(releases)
    if not releases.is_dir():
        return {"under": tag}
    with choosing(releases):
        beside(releases, gateways)
        carried, worked = topics_of(TOPIC / "releases.py", releases).carried, Path(gateways) / "current"
        carries = carried(Path(gateways) / tag)
        if worked.is_symlink() and carried(worked) <= carries:
            return {"under": tag}  # up: it carries all that the one that works does
        if past := {release: topics for release, topics in runs(releases).items() if release not in carries}:
            raise Refused(f"{tag} is of before what is here, or not known to carry it: " + "; ".join(
                f"{release}: {len(topics)} Topics{' (' + ', '.join(topics[:5]) + ')' if topics else ''}"
                f"{', and it is the one that serves' if release == serving(releases) else ''}" for release, topics in past.items()))
        return {"under": tag}


def status(releases):
    releases = Path(releases)
    names = sorted(p.name for p in releases.iterdir() if NAME_RE.match(p.name) and p.is_dir()) if releases.is_dir() else []
    return {"serving": serving(releases), "installed": names, "runs": {str(k): len(v) for k, v in runs(releases).items()} if names else {}}


def main(argv):
    os.umask(0o022)
    sys.dont_write_bytecode = True
    try:
        match argv:
            case ["install", releases, gateways, name, digest]:
                with tempfile.NamedTemporaryFile(prefix="core-", suffix=".tgz") as archive:
                    shutil.copyfileobj(sys.stdin.buffer, archive)
                    archive.flush()
                    out = install(releases, gateways, name, digest, archive.name)
            case ["ready", releases, _, name]:
                out = ready(releases, name)
            case ["use", releases, gateways, name]:
                out = use(releases, gateways, name)
            case ["under", releases, gateways, tag]:
                out = under(releases, gateways, tag)
            case ["lock", releases, _]:
                with choosing(releases):
                    out = {}
            case ["status", releases, _]:
                out = status(releases)
            case _:
                print(__doc__, file=sys.stderr)
                return 2
    except (Refused, OSError) as error:
        print(json.dumps({"error": str(error)[:2000]}))
        return 1
    print(json.dumps(out))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
