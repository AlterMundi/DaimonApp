#!/usr/bin/env python3
"""The package of the Daimon core: packing it, putting it in a body beside the others, and going to one or back.

  core_release.py install RELEASES GATEWAYS NAME SHA256 < NAME.tgz   put it beside the others, whole and checked; what serves stays
  core_release.py use RELEASES GATEWAYS NAME|none       `daimon-release use`; the way back is the same with the one before, or `none`
  core_release.py under RELEASES GATEWAYS TAG           refused while a core that serves here, or that a Topic runs, is later than the Gateway TAG
  core_release.py status RELEASES GATEWAYS              what is there, what serves, and what each Topic runs

fleet_body.py runs it as the user whose Topics follow RELEASES/current (scripts/topic/releases.py), never as root, and has looked before that every
release here knows the rule of the core. It moves no conversation, writes no entry and starts no unit.

RELEASES is made from nothing: RELEASES/gateway, a link to GATEWAYS by which `daimon-release use` and `start-topic` judge a core, is there before
the first release, and so before any command to choose one.

A package is NAME/ (core-COMMIT8) with only what its commit has, read from git, and its programs. What a body has of its own and is of no
commit (HOST_OWN) is never packed: it is in one place, RELEASES/own, and every release reaches it by a link.
Standard library only.
"""
from __future__ import annotations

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
RULE = "scripts/topic/core-rule"  # the mark of a release that knows the rule of the core (releases.py, `knows`)
IDENTITIES = "adapters/*/identity-first/*"
TOPIC = Path(__file__).resolve().parents[2] / "scripts/topic"  # of this very release of the tool


class Refused(Exception):
    """What was asked was not done, and why. What serves is what `serving` says."""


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
    if RULE not in found:
        raise Refused(f"{commit[:8]} has no {RULE}: it does not know the rule of the core")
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
            raise Refused(f"{apart[0]}/ of {name} is not the one of this body, {OWN}/{apart[0]}")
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


def topics_of(releases):
    """releases.py of this tool, which knows the Topics of this user, over RELEASES."""
    os.environ["DAIMON_CORE_RELEASES"] = str(Path(releases).resolve())
    spec = importlib.util.spec_from_file_location("releases_of", TOPIC / "releases.py")
    of = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(of)
    return of


# ---------------------------------------------------------------- acts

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


def _name(name):
    if not NAME_RE.match(name):
        raise Refused(f"{name!r} is no name of a core release")


def install(releases, gateways, name, digest, archive):
    """Puts the package beside the releases of this user. Nothing that runs changes. Again, it checks what is there."""
    releases = Path(releases)
    if os.geteuid() == 0:
        raise Refused("a release is of the user whose Topics follow it, not of root")
    _name(name)
    releases.mkdir(mode=0o700, parents=True, exist_ok=True)
    if not (link := releases / "gateway").is_symlink():
        link.symlink_to(gateways)
    for own in HOST_OWN:
        (releases / OWN / own).mkdir(mode=0o700, parents=True, exist_ok=True)
    (releases / "use.lock").touch()
    for left in releases.glob(".install-*"):  # of one that was cut
        shutil.rmtree(left, ignore_errors=True)
    dest, was = releases / name, "already"
    if not dest.exists():
        with tempfile.TemporaryDirectory(prefix=".install-", dir=releases) as tmp:
            at = _extract(archive, name, digest, Path(tmp))
            if not topics_of(releases).knows(at):
                raise Refused(f"{name} has no readable mark that it knows the rule of the core")
            subprocess.run(["sync", "-f", str(at)], check=False)
            at.rename(dest)
            was = "new"
    check(dest, name)
    return {"name": name, "installed": was}


def _release(releases, *args):
    """daimon-release of this tool."""
    return subprocess.run([sys.executable, "-B", str(TOPIC / "daimon-release"), *args], capture_output=True, text=True,
                          env={**os.environ, "DAIMON_CORE_RELEASES": str(Path(releases).resolve())})


def use(releases, name):
    """`daimon-release use NAME`, which looks at all, with its lock held. What serves after it says whether it was done."""
    if os.geteuid() == 0:
        raise Refused("what serves is chosen by the user whose Topics follow it, not by root")
    if name != NONE:
        _name(name)
    if (before := serving(releases) or NONE) == name:
        return {"name": name, "used": "already", "before": before}
    if name != NONE:
        check(Path(releases) / name, name)
    done = _release(releases, "use", name)
    said = (done.stdout + done.stderr).strip()[-2000:]
    if (serving(releases) or NONE) != name:
        raise Refused(said or f"daimon-release ended with {done.returncode}")
    return {"name": name, "used": "new", "before": before, "said": said}


UNKNOWN = "what it runs is not known"


def runs(releases):
    """{release: the Topics that run it}, and `current` in its place; under UNKNOWN those of which that cannot be said now. One that is down counts for
    nothing: it starts by a start-topic that knows the rule."""
    found, of, said = {now: []} if (now := serving(releases)) else {}, topics_of(releases), {}
    topics = {at.name.removeprefix("daimon-"): at for at in (p.parent for p in sorted(of.STATE.glob("daimon-*/entry.json")))}
    if up := {name for name, at in topics.items() if of.state(at.name) != "down"}:
        done = _release(releases, "status", "--json")
        try:
            said = {t["topic"]: t.get("running") for t in json.loads(done.stdout)["topics"]}
        except (ValueError, KeyError):
            pass
    for name, at in topics.items():
        try:
            can = {of.pinned(p.read_text()) for p in of.files(name, at)}  # one that names a release does not ask
        except (OSError, ValueError, AttributeError):
            can = {UNKNOWN}
        for release in (can | ({said.get(name) or UNKNOWN} if name in up else set())) - {None}:
            found.setdefault(release, []).append(name)
    return found


def under(releases, gateways, tag):
    """Whoever asks wrote GATEWAYS/lowest before, and holds the lock of `use` until TAG serves."""
    carries = {name_of(c) for c in (Path(gateways) / tag / "holds").read_text().split()}
    if past := {release: topics for release, topics in runs(releases).items() if release not in carries}:
        raise Refused(f"{tag} is of before what is here: " + "; ".join(
            f"{release}: {len(topics)} Topics{' (' + ', '.join(topics[:5]) + ')' if topics else ''}"
            f"{', and it is the one that serves' if release == serving(releases) else ''}" for release, topics in past.items()))
    return {"under": tag}


def status(releases):
    releases = Path(releases)
    names = sorted(p.name for p in releases.iterdir() if NAME_RE.match(p.name)) if releases.is_dir() else []
    return {"serving": serving(releases), "installed": names, "runs": {k: len(v) for k, v in runs(releases).items()} if names else {}}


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
            case ["use", releases, _, name]:
                out = use(releases, name)
            case ["under", releases, gateways, tag]:
                out = under(releases, gateways, tag)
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
