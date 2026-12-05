#!/usr/bin/env python3
"""Check that the standing identity Gateway serves equals the text on main.

Reads what the installed Gateway would place for each harness with
`daimon-gateway --identity-prompt CONFIG TOPIC HARNESS` and compares those
exact bytes with the identity file at a Git ref (normally the identity
repository's main). Exits 1 when any harness is unselected or differs.

The report names harnesses, digests and the commit only; it never prints the
identity text or the served file path.
"""
import argparse
import hashlib
import json
import subprocess
import sys

HARNESSES = ("claude", "antigravity", "muse", "codex")


def main_text(repo, ref, path):
    commit = subprocess.run(["git", "-C", repo, "rev-parse", "--verify", f"{ref}^{{commit}}"],
                            check=True, capture_output=True, text=True).stdout.strip()
    blob = subprocess.run(["git", "-C", repo, "show", f"{commit}:{path}"],
                          check=True, capture_output=True).stdout
    return commit, blob.decode("utf-8")


def served(gateway, config, topic, harness):
    out = subprocess.run([gateway, "--identity-prompt", config, topic, harness],
                         check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def check(gateway, config, topic, harnesses, repo, ref, path):
    commit, expected = main_text(repo, ref, path)
    digest = hashlib.sha256(expected.encode("utf-8")).hexdigest()
    report = {"ref": ref, "commit": commit, "main_sha256": digest, "served": {}, "equal": True}
    for harness in harnesses:
        preview = served(gateway, config, topic, harness)
        if preview is None:
            report["served"][harness] = {"selected": False}
            report["equal"] = False
            continue
        text = preview["text"]
        same = (text == expected
                and preview["revision_sha256"] == digest
                and hashlib.sha256(text.encode("utf-8")).hexdigest() == digest)
        report["served"][harness] = {"selected": True, "position": preview["position"],
                                     "sha256": preview["revision_sha256"], "equal": same}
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
    return parser.parse_args(argv)


if __name__ == "__main__":
    args = parse(sys.argv[1:])
    result = check(args.gateway, args.config, args.topic, args.harness or HARNESSES,
                   args.repo, args.ref, args.path)
    print(json.dumps(result, indent=2, sort_keys=True))
    sys.exit(0 if result["equal"] else 1)
