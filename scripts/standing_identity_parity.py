#!/usr/bin/env python3
"""Check that the standing identity Gateway serves equals the text on main.

Reads what the installed Gateway would place for each harness with
`daimon-gateway --identity-prompt CONFIG TOPIC HARNESS` and compares those
exact bytes with the identity file at a Git ref (normally the identity
repository's main). With --template and --fields, that file must also equal
the shared template rendered with the being's fields, both read at the same
ref (scripts/standing_identity_render.py). Exits 1 when any harness is
unselected or differs, or when the file is not the rendered template.

Gateway serves the shared conversation style after the identity unless the
being turns it off or overrides it. The expected style is the shared block
of the Gateway source that built the binary: --style-repo and --style-ref
(normally the release's source commit), or by default the block beside this
script. An owner override is reported as such; its served bytes must still
follow main's identity exactly.

The report names harnesses, digests and the commit only; it never prints the
identity text or the served file path.
"""
import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import standing_identity_render as render  # noqa: E402

HARNESSES = ("claude", "antigravity", "muse", "codex")
STYLE_PATH = "identity/conversation-style.md"
LOCAL_STYLE = Path(__file__).resolve().parents[1] / STYLE_PATH


def compose(identity, style):
    """Gateway's composition: the identity bytes, a blank line, the style."""
    if style is None:
        return identity
    return identity + ("\n" if identity.endswith("\n") else "\n\n") + style


def sha256(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def shared_style(style_repo=None, style_ref=None):
    if style_repo:
        commit = subprocess.run(["git", "-C", style_repo, "rev-parse", "--verify",
                                 f"{style_ref or 'HEAD'}^{{commit}}"],
                                check=True, capture_output=True, text=True).stdout.strip()
        return commit, blob(style_repo, commit, STYLE_PATH)
    return None, LOCAL_STYLE.read_text(encoding="utf-8")


def blob(repo, commit, path):
    return subprocess.run(["git", "-C", repo, "show", f"{commit}:{path}"],
                          check=True, capture_output=True).stdout.decode("utf-8")


def main_text(repo, ref, path):
    commit = subprocess.run(["git", "-C", repo, "rev-parse", "--verify", f"{ref}^{{commit}}"],
                            check=True, capture_output=True, text=True).stdout.strip()
    return commit, blob(repo, commit, path)


def rendered_equal(repo, commit, expected, template, fields):
    try:
        text = render.render(blob(repo, commit, template), json.loads(blob(repo, commit, fields)))
    except (render.TemplateError, ValueError):
        return False
    return text == expected


def served(gateway, config, topic, harness):
    out = subprocess.run([gateway, "--identity-prompt", config, topic, harness],
                         check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def check(gateway, config, topic, harnesses, repo, ref, path, template=None, fields=None,
          style_repo=None, style_ref=None):
    commit, expected = main_text(repo, ref, path)
    digest = sha256(expected)
    style_commit, style = shared_style(style_repo, style_ref)
    report = {"ref": ref, "commit": commit, "main_sha256": digest, "served": {}, "equal": True,
              "conversation_style": {"commit": style_commit, "shared_sha256": sha256(style)}}
    if template or fields:
        same = bool(template and fields) and rendered_equal(repo, commit, expected, template, fields)
        report["rendered_from_template"] = same
        report["equal"] = same
    for harness in harnesses:
        preview = served(gateway, config, topic, harness)
        if preview is None:
            report["served"][harness] = {"selected": False}
            report["equal"] = False
            continue
        text = preview["text"]
        source = (preview.get("conversation_style") or {"source": "off"})["source"]
        if source == "shared":
            want = compose(expected, style)
        elif source == "override":
            prefix = compose(expected, "")
            want = text if text.startswith(prefix) and len(text) > len(prefix) else None
        else:
            want = expected
        same = (want is not None and text == want
                and preview.get("identity_sha256", digest) == digest
                and preview["revision_sha256"] == sha256(want)
                and sha256(text) == preview["revision_sha256"])
        report["served"][harness] = {"selected": True, "position": preview["position"],
                                     "sha256": preview["revision_sha256"],
                                     "conversation_style": source, "equal": same}
        report["equal"] = report["equal"] and same
    return report


def parse(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--gateway", required=True, help="installed daimon-gateway executable")
    parser.add_argument("--config", required=True, help="receiving Gateway profile")
    parser.add_argument("--topic", required=True, help="Gateway session record ID or matrix")
    parser.add_argument("--harness", action="append", choices=HARNESSES,
                        help="harness to check (repeatable; default all supported)")
    parser.add_argument("--repo", required=True, help="identity repository checkout")
    parser.add_argument("--ref", default="origin/main")
    parser.add_argument("--path", required=True, help="identity file path inside the repository")
    parser.add_argument("--template", help="shared template path inside the repository")
    parser.add_argument("--fields", help="the being's template fields (JSON) inside the repository")
    parser.add_argument("--style-repo", help="Gateway source checkout holding the shared conversation style")
    parser.add_argument("--style-ref", help="commit of that checkout that built the binary (default HEAD)")
    return parser.parse_args(argv)


if __name__ == "__main__":
    args = parse(sys.argv[1:])
    result = check(args.gateway, args.config, args.topic, args.harness or HARNESSES,
                   args.repo, args.ref, args.path, args.template, args.fields,
                   args.style_repo, args.style_ref)
    print(json.dumps(result, indent=2, sort_keys=True))
    sys.exit(0 if result["equal"] else 1)
