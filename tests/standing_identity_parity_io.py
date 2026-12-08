#!/usr/bin/env python3
"""The built Gateway serves exactly main's standing identity to every harness.

Builds a disposable identity repository whose main holds the identity file,
serves a checkout of it through the built executable's --identity-prompt
readback for Claude, Antigravity and Muse, and requires the parity check to
pass. A drifted served file, an unselected harness and a foreign main must fail.
The shared conversation style follows the identity by default; turning it off,
an owner override and a style that differs from the Gateway source are checked.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import standing_identity_parity as parity  # noqa: E402

TEXT = "A daimon is a being above model and harness.\nSegunda línea, ñ.\n"


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


def verify(binary):
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        repo = root / "identity"
        repo.mkdir()
        git(repo, "init", "-q", "-b", "main")
        git(repo, "config", "user.email", "fixture@example.invalid")
        git(repo, "config", "user.name", "Fixture")
        (repo / "identity").mkdir()
        source = repo / "identity" / "standing-identity.md"
        source.write_text(TEXT, encoding="utf-8")
        git(repo, "add", ".")
        git(repo, "commit", "-q", "-m", "Standing identity")
        served = root / "served-standing-identity.md"
        served.write_text(TEXT, encoding="utf-8")
        served.chmod(0o600)
        gateway = root / "daimon-gateway"
        gateway.symlink_to(Path(binary).resolve())
        config = root / "gateway.toml"

        def select(*lines):
            config.write_text("\n".join([
                f'db_path="{root / "state.sqlite"}"', "startup_admin_ids=[100]",
                "[telegram]", "enabled=false",
                "[codex]", 'binary="/bin/false"', f'default_cwd="{root}"',
                "[identity_prompt]", 'being_ref="dm:being:v1:fixture"', f'file="{served}"',
                *lines, ""]))

        def run(**style):
            return parity.check(str(gateway), str(config), "7", parity.HARNESSES,
                                str(repo), "main", "identity/standing-identity.md", **style)

        select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]")
        report = run()
        assert report["equal"], report
        # Identity first is the default wherever the harness can replace its base prompt.
        assert {name: row["position"] for name, row in report["served"].items()} == {
            "claude": "claude_code.system_prompt.custom.first",
            "antigravity": "antigravity.acp._meta.system_prompt.append",
            "muse": "muse.run.system_prompt_append",
            "codex": "codex.base_instructions.first",
        }, report
        assert TEXT not in json.dumps(report) and str(served) not in json.dumps(report)
        assert all(row["conversation_style"] == "shared" for row in report["served"].values()), report

        # The expected style comes from the Gateway source; a different source fails.
        same = root / "same-gateway"
        same.mkdir()
        git(same, "init", "-q", "-b", "main")
        git(same, "config", "user.email", "fixture@example.invalid")
        git(same, "config", "user.name", "Fixture")
        (same / "identity").mkdir()
        (same / parity.STYLE_PATH).write_text(parity.LOCAL_STYLE.read_text(encoding="utf-8"), encoding="utf-8")
        git(same, "add", ".")
        git(same, "commit", "-q", "-m", "Style")
        assert run(style_repo=str(same), style_ref="main")["equal"]
        other = root / "other-gateway"
        other.mkdir()
        git(other, "init", "-q", "-b", "main")
        git(other, "config", "user.email", "fixture@example.invalid")
        git(other, "config", "user.name", "Fixture")
        (other / "identity").mkdir()
        (other / parity.STYLE_PATH).write_text("A different style.\n", encoding="utf-8")
        git(other, "add", ".")
        git(other, "commit", "-q", "-m", "Style")
        report = run(style_repo=str(other), style_ref="main")
        assert not report["equal"] and not any(row["equal"] for row in report["served"].values()), report

        # Off for this being: main's identity alone.
        select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]",
               "conversation_style=false")
        report = run()
        assert report["equal"] and all(row["conversation_style"] == "off"
                                       for row in report["served"].values()), report

        # An owner override follows main's identity and is reported as an override.
        own = root / "own-style.md"
        own.write_text("Own style.\n", encoding="utf-8")
        own.chmod(0o600)
        select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]",
               f'conversation_style_file="{own}"')
        report = run()
        assert report["equal"] is True and all(row["conversation_style"] == "override"
                                               for row in report["served"].values()), report
        assert run(style_override="Own style.\n")["equal"] is True
        report = run(style_override="Another style.\n")
        assert report["equal"] is False and not any(row["equal"] for row in report["served"].values()), report
        select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]")

        cli = subprocess.run([sys.executable, "-B", str(Path(parity.__file__)), "--gateway", str(gateway),
                              "--config", str(config), "--topic", "7", "--repo", str(repo),
                              "--ref", "main", "--path", "identity/standing-identity.md"],
                             capture_output=True, text=True)
        assert cli.returncode == 0 and json.loads(cli.stdout)["equal"], cli.stdout + cli.stderr

        # Rollback switches: the whole being, then one topic.
        for rollback in (("identity_first=false",), ("identity_first_disabled_topics=[7]",)):
            select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]", *rollback)
            report = run()
            assert report["equal"] and {name: row["position"] for name, row in report["served"].items()} == {
                "claude": "claude_code.system_prompt.append.first",
                "antigravity": "antigravity.acp._meta.system_prompt.append",
                "muse": "muse.run.system_prompt_append",
                "codex": "codex.developer_instructions.first",
            }, report

        select("claude_topics=[7]", "muse_all_topics=true", "codex_topics=[7]")
        report = run()
        assert not report["equal"] and report["served"]["antigravity"] == {"selected": False}, report

        select("claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]")
        served.write_text(TEXT + "Drift.\n", encoding="utf-8")
        report = run()
        assert not report["equal"] and not any(row["equal"] for row in report["served"].values()), report

        served.write_text(TEXT, encoding="utf-8")
        source.write_text("A later main revision.\n", encoding="utf-8")
        git(repo, "commit", "-q", "-am", "Advance main")
        report = run()
        assert not report["equal"], report
        cli = subprocess.run([sys.executable, "-B", str(Path(parity.__file__)), "--gateway", str(gateway),
                              "--config", str(config), "--topic", "7", "--repo", str(repo),
                              "--ref", "main", "--path", "identity/standing-identity.md"],
                             capture_output=True, text=True)
        assert cli.returncode == 1, cli.stdout + cli.stderr


def verify_reported_digests():
    """Without a built binary: a reply with a style digest that does not match
    the served bytes fails, and a binary that does not report the identity
    digest is "unknown", not equal."""
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        repo = root / "identity"
        repo.mkdir()
        git(repo, "init", "-q", "-b", "main")
        git(repo, "config", "user.email", "fixture@example.invalid")
        git(repo, "config", "user.name", "Fixture")
        (repo / "identity").mkdir()
        (repo / "identity" / "standing-identity.md").write_text(TEXT, encoding="utf-8")
        git(repo, "add", ".")
        git(repo, "commit", "-q", "-m", "Standing identity")
        own = "Own style.\n"
        text = parity.compose(TEXT, own)
        reply = root / "reply.json"
        gateway = root / "gateway"
        gateway.write_text(f"#!/bin/sh\nexec cat {reply}\n")
        gateway.chmod(0o700)

        def run(**preview):
            body = dict(text=text, position="fixture", revision_sha256=parity.sha256(text),
                        identity_sha256=parity.sha256(TEXT),
                        conversation_style={"source": "override", "sha256": parity.sha256(own)})
            body.update(preview)
            reply.write_text(json.dumps({k: v for k, v in body.items() if v is not None}))
            return parity.check(str(gateway), "unused", "7", ("claude",), str(repo), "main",
                                "identity/standing-identity.md")

        assert run()["equal"] is True
        report = run(conversation_style={"source": "override", "sha256": parity.sha256("Other.\n")})
        assert report["equal"] is False, report
        report = run(identity_sha256=None)
        assert report["equal"] == "unknown" and report["served"]["claude"]["equal"] == "unknown", report
        report = run(identity_sha256=parity.sha256("Other.\n"))
        assert report["equal"] is False, report


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Usage: standing_identity_parity_io.py BUILT_TELECODEX")
    os.umask(0o022)
    verify_reported_digests()
    verify(sys.argv[1])
    print("standing identity parity: ok")
