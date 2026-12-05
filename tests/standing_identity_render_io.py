#!/usr/bin/env python3
"""The shared standing identity template renders each being's own text, and
the parity check requires main's identity file to be that rendering.

Renderer cases run without a Gateway. With a built executable the parity check
serves a fixture identity repository whose main holds the template, the being's
fields and the rendered file: it passes, and fails when the committed file
drifts from the template or the fields are invalid.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import standing_identity_parity as parity  # noqa: E402
import standing_identity_render as render  # noqa: E402

TEMPLATE = """# I am {{name}}, a daimon

Shared text, ñ.

{{#claude_pool}}
## Pool

{{pool_decider}} decided it.

{{/claude_pool}}
{{^claude_pool}}
No pool.

{{/claude_pool}}
## Last
"""
FIELDS = {"name": "Fixture", "claude_pool": True, "pool_decider": "Someone",
          "about": {"human": "notes are not rendered"}}


def renderer_cases():
    text = render.render(TEMPLATE, FIELDS)
    assert text == "# I am Fixture, a daimon\n\nShared text, ñ.\n\n## Pool\n\nSomeone decided it.\n\n## Last\n", text
    other = render.render(TEMPLATE, {"name": "Other", "claude_pool": False})
    assert other == "# I am Other, a daimon\n\nShared text, ñ.\n\nNo pool.\n\n## Last\n", other
    for bad in ({"name": "X", "claude_pool": True},
                {**FIELDS, "renamed": "y"},
                {**FIELDS, "claude_pool": "yes"},
                {**FIELDS, "name": 7}):
        try:
            render.render(TEMPLATE, bad)
        except render.TemplateError:
            continue
        raise AssertionError(f"accepted invalid fields: {sorted(bad)}")
    try:
        render.render("{{#open}}never closed", {"open": True})
    except render.TemplateError:
        pass
    else:
        raise AssertionError("accepted an unbalanced section")


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


def parity_cases(binary):
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        repo = root / "identity"
        (repo / "identity" / "templates").mkdir(parents=True)
        (repo / "identity" / "fixture").mkdir()
        git(repo, "init", "-q", "-b", "main")
        git(repo, "config", "user.email", "fixture@example.invalid")
        git(repo, "config", "user.name", "Fixture")
        template = repo / "identity" / "templates" / "standing-identity.md"
        fields = repo / "identity" / "fixture" / "standing-identity.json"
        rendered = repo / "identity" / "fixture" / "STANDING-IDENTITY.md"
        template.write_text(TEMPLATE, encoding="utf-8")
        fields.write_text(json.dumps(FIELDS), encoding="utf-8")
        text = render.render(TEMPLATE, FIELDS)
        rendered.write_text(text, encoding="utf-8")
        git(repo, "add", ".")
        git(repo, "commit", "-q", "-m", "Standing identity")
        served = root / "served-standing-identity.md"
        served.write_text(text, encoding="utf-8")
        served.chmod(0o600)
        gateway = root / "daimon-gateway"
        gateway.symlink_to(Path(binary).resolve())
        config = root / "gateway.toml"
        config.write_text("\n".join([
            f'db_path="{root / "state.sqlite"}"', "startup_admin_ids=[100]",
            "[telegram]", "enabled=false",
            "[codex]", 'binary="/bin/false"', f'default_cwd="{root}"',
            "[identity_prompt]", 'being_ref="dm:being:v1:fixture"', f'file="{served}"',
            "claude_topics=[7]", "antigravity_topics=[7]", "muse_all_topics=true", "codex_topics=[7]", ""]))
        paths = ("identity/fixture/STANDING-IDENTITY.md", "identity/templates/standing-identity.md",
                 "identity/fixture/standing-identity.json")

        def run(*, template_path=paths[1], fields_path=paths[2]):
            return parity.check(str(gateway), str(config), "7", parity.HARNESSES, str(repo), "main",
                                paths[0], template_path, fields_path)

        report = run()
        assert report["equal"] and report["rendered_from_template"], report
        assert "Fixture" not in json.dumps(report) and str(served) not in json.dumps(report)
        cli = subprocess.run([sys.executable, "-B", str(Path(parity.__file__)), "--gateway", str(gateway),
                              "--config", str(config), "--topic", "7", "--repo", str(repo), "--ref", "main",
                              "--path", paths[0], "--template", paths[1], "--fields", paths[2]],
                             capture_output=True, text=True)
        assert cli.returncode == 0 and json.loads(cli.stdout)["rendered_from_template"], cli.stdout + cli.stderr

        # Only one of the two template arguments cannot prove the rendering.
        report = run(fields_path=None)
        assert not report["equal"] and not report["rendered_from_template"], report

        # Served and main agree, but main's file was edited by hand: not the template.
        drift = text + "Hand edit.\n"
        rendered.write_text(drift, encoding="utf-8")
        served.write_text(drift, encoding="utf-8")
        git(repo, "commit", "-q", "-am", "Hand edit")
        report = run()
        assert not report["equal"] and not report["rendered_from_template"], report
        assert all(row["equal"] for row in report["served"].values()), report

        # Fields that no longer fit the template fail instead of rendering partially.
        rendered.write_text(text, encoding="utf-8")
        served.write_text(text, encoding="utf-8")
        fields.write_text(json.dumps({**FIELDS, "renamed": "y"}), encoding="utf-8")
        git(repo, "commit", "-q", "-am", "Invalid fields")
        report = run()
        assert not report["equal"] and not report["rendered_from_template"], report


if __name__ == "__main__":
    if len(sys.argv) > 2:
        raise SystemExit("Usage: standing_identity_render_io.py [BUILT_TELECODEX]")
    os.umask(0o022)
    renderer_cases()
    if len(sys.argv) == 2:
        parity_cases(sys.argv[1])
    print("standing identity template: ok")
