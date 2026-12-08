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
follow main's identity exactly, and the bytes after it must match the style
digest the binary reports (and --style-override, when given). A binary too
old to report the identity digest is reported as "unknown", never as equal.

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


def combine(left, right):
    """True only when both are True; False wins over "unknown"."""
    if left is False or right is False:
        return False
    return True if left is True and right is True else "unknown"


def check(gateway, config, topic, harnesses, repo, ref, path, template=None, fields=None,
          style_repo=None, style_ref=None, style_override=None):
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
        reported = preview.get("conversation_style") or {"source": "off"}
        source = reported["source"]
        if source == "shared":
            want = compose(expected, style)
            if reported.get("sha256") not in (None, sha256(style)):
                want = None
        elif source == "override":
            prefix = compose(expected, "")
            tail = text[len(prefix):] if text.startswith(prefix) else ""
            want = (text if tail and reported.get("sha256") == sha256(tail)
                    and (style_override is None or sha256(style_override) == sha256(tail)) else None)
        else:
            want = expected
        same = (want is not None and text == want
                and preview["revision_sha256"] == sha256(want)
                and sha256(text) == preview["revision_sha256"])
        identity = preview.get("identity_sha256")
        if identity is None:
            # An older binary does not report the identity digest.
            same = "unknown" if same else False
        elif identity != digest:
            same = False
        report["served"][harness] = {"selected": True, "position": preview["position"],
                                     "sha256": preview["revision_sha256"],
                                     "conversation_style": source, "equal": same}
        report["equal"] = combine(report["equal"], same)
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
    parser.add_argument("--style-override", help="the being's conversation style override file, when configured")
    return parser.parse_args(argv)


if __name__ == "__main__":
    args = parse(sys.argv[1:])
    result = check(args.gateway, args.config, args.topic, args.harness or HARNESSES,
                   args.repo, args.ref, args.path, args.template, args.fields,
                   args.style_repo, args.style_ref,
                   Path(args.style_override).read_text(encoding="utf-8") if args.style_override else None)
    print(json.dumps(result, indent=2, sort_keys=True))
    sys.exit(0 if result["equal"] is True else 1)
