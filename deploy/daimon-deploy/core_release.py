#!/usr/bin/env python3
"""The package of the Daimon core: packing it, putting it beside the releases that serve, and going to one or back.

  core_release.py install RELEASES NAME SHA256 < NAME.tgz   put it beside the others, whole and checked; what serves stays
  core_release.py use RELEASES NAME                         `daimon-release use NAME`; the way back is the same with the one before
  core_release.py status RELEASES                           what is there and what serves

One installer for every body: daimon_deploy.py runs it here and fleet_body.py runs it inside a fleet body, always as the user whose Topics
follow RELEASES/current (scripts/topic/releases.py) and never as root. It moves no conversation, writes no entry and starts no unit: with
no Topic on the core nothing reads what it installs.

A package is NAME/ (core-COMMIT8) with only what comes of its commit. What a body has of its own and is of no commit (HOST_OWN: the seeds
of its Topics, a runtime put there by hand) is never packed: an install carries it over from the release that serves in that body.
Standard library only.
"""
from __future__ import annotations

import contextlib
import datetime
import fcntl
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
PROGRAMS = ("daimon-entry", "daimon-engine-flag", "daimon-claude-adapter", "daimon-codex-adapter", "daimon-acp-adapter",
            "daimon-agy-sdk-adapter", "daimon-reference-adapter")
# Files of the tree, beside those of scripts/topic/release-files.txt: {path in the tree: path in the package}.
LISTED = "scripts/topic/release-files.txt"
FILES = {"scripts/core/dmk_curate_mcp.py": "scripts/dmk_curate_mcp.py", "scripts/m5/telegram_relay.py": "scripts/telegram_relay.py",
         **{f: f for f in ("scripts/core_handoff_seed.py", "scripts/core_native_transcript.py", "scripts/harness_identity_appendix.py",
                           "adapters/claude/account-pool.py", "adapters/claude-contract/agent-sdk-bridge.mjs")}}
IDENTITIES = "adapters/*/identity-first/*"


class Refused(Exception):
    """Nothing changed, and why."""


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

def tree_files(tree):
    """{path in the package: path in TREE} of what a release takes of the checkout TREE."""
    tree = Path(tree)
    found = {to: tree / of for of, to in FILES.items()}
    found.update((n, tree / n) for n in (tree / LISTED).read_text().split() if n != RECORD)
    found.update((str(p.relative_to(tree)), p) for p in tree.glob(IDENTITIES) if p.is_file())
    if gone := sorted(to for to, of in found.items() if not of.is_file()):
        raise Refused(f"{tree} lacks files of the package: {', '.join(gone)}")
    return found


def pack(tree, programs, record, version, out, when):
    """OUT, a tar.gz of the release: the same bytes for the same content. PROGRAMS is the folder of the built ones; RECORD its acceptance."""
    content = {to: (of.read_bytes(), bool(of.stat().st_mode & 0o100)) for to, of in tree_files(tree).items()}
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
        extra = {n for n in there - set(sums) if n.split("/")[0] not in HOST_OWN}  # those may be put there by hand
        wrong = sorted((extra | set(sums) - there) - {SUMS}) or sorted(n for n, digest in sums.items() if sha256(at / n) != digest)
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


def named_files(package, releases):
    """Refuses PACKAGE when it lacks a file that a Topic of this user names (its entry, its lists of servers, its units, the opener's), as it
    will be named once the Topic follows `current`. Read only, with the package's own releases.py. How many live files were read."""
    releases, was_env = str(Path(releases).resolve()), os.environ.get("DAIMON_CORE_RELEASES")
    os.environ["DAIMON_CORE_RELEASES"] = releases
    try:
        spec = importlib.util.spec_from_file_location("packaged_releases", Path(package) / "scripts/topic/releases.py")
        of = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(of)
    finally:
        os.environ.pop("DAIMON_CORE_RELEASES") if was_env is None else os.environ.update(DAIMON_CORE_RELEASES=was_env)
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
    """The release of ARCHIVE in INTO, whose digest and content were checked."""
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
    check(at, name)
    return at


def install(releases, name, digest, archive):
    """Puts the package beside the releases of this user. Nothing that runs changes. Again, it checks what is there."""
    releases, archive = Path(releases), Path(archive)
    if os.geteuid() == 0:
        raise Refused("the core is installed by the user whose Topics follow it, not by root")
    if not NAME_RE.match(name):
        raise Refused(f"{name!r} is no name of a core release")
    releases.mkdir(mode=0o700, parents=True, exist_ok=True)
    with _one_at_a_time(releases), tempfile.TemporaryDirectory(prefix=".installing-", dir=releases) as tmp:
        dest, before = releases / name, serving(releases)
        if dest.exists():
            check(dest, name)
            return {"name": name, "installed": "already", "live_files": named_files(dest, releases)}
        at = _extract(archive, name, digest, Path(tmp))
        carried = []
        for own in HOST_OWN:
            if before and (releases / before / own).is_dir():
                shutil.copytree(releases / before / own, at / own, symlinks=False, ignore=shutil.ignore_patterns("__pycache__"))
                carried.append(own)
        with open(at / SUMS, "a") as sums:
            sums.writelines(f"{sha256(p)}  {p.relative_to(at)}\n" for own in carried for p in sorted((at / own).rglob("*")) if p.is_file())
        check(at, name)
        read = named_files(at, releases)
        subprocess.run(["sync", "-f", str(at)], check=False)
        at.rename(dest)
        with open(releases / "deploy-log.txt", "a") as log:
            log.write(f"{datetime.datetime.now(datetime.timezone.utc):%Y-%m-%dT%H:%M:%SZ} installed {name}, not serving\n")
        return {"name": name, "installed": "new", "carried": carried, "live_files": read}


def use(releases, name):
    """`daimon-release use NAME`, by the release that serves, or by NAME itself where none does yet."""
    releases = Path(releases)
    if os.geteuid() == 0:
        raise Refused("what serves is chosen by the user whose Topics follow it, not by root")
    before = serving(releases)
    if before == name:
        return {"name": name, "used": "already", "before": before}
    program = releases / (before or name) / "scripts/topic/daimon-release"
    if not NAME_RE.match(name) or not program.is_file():
        raise Refused(f"{name} is not installed in {releases}")
    done = subprocess.run([sys.executable, "-B", str(program), "use", name], capture_output=True, text=True,
                          env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"})
    said = (done.stdout + done.stderr).strip()[-2000:]
    if done.returncode or serving(releases) != name:
        raise Refused(said or f"daimon-release ended with {done.returncode}")
    return {"name": name, "used": "new", "before": before, "said": said}


def status(releases):
    releases = Path(releases)
    names = sorted(p.name for p in releases.iterdir() if NAME_RE.match(p.name) and p.is_dir()) if releases.is_dir() else []
    return {"serving": serving(releases), "installed": names}


def main(argv):
    os.umask(0o022)
    sys.dont_write_bytecode = True
    try:
        match argv:
            case ["install", releases, name, digest]:
                with tempfile.NamedTemporaryFile(prefix="core-", suffix=".tgz") as archive:
                    shutil.copyfileobj(sys.stdin.buffer, archive)
                    archive.flush()
                    out = install(releases, name, digest, archive.name)
            case ["use", releases, name]:
                out = use(releases, name)
            case ["status", releases]:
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
