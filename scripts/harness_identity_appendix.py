#!/usr/bin/env python3
"""Check the identity-first operational appendices against the installed harnesses.

Identity first replaces a harness's own base prompt with the standing identity
followed by a reviewed operational appendix: the harness's default prompt minus
its role framing. Each appendix `<name>.md` has a `<name>.source.json` holding
every block of the captured default prompt, in order, tagged keep or drop.
A kept block may also carry `appendix`: the reviewed trim of that block (for
example without a line that tells the being how to sound or hands people local
paths). The appendix uses the trim; captures are still compared with the
block's captured `text`, so a harness upgrade is detected the same way.
A later version whose captured prompt is the same, byte for byte, is listed in
the source's `same_in`, with no copy of the files, and beside the appendix in
`adapters/kit/src/context.rs`.

  static            every appendix equals the kept blocks of its source
  claude --binary   capture Claude Code's default system prompt inertly and
                    compare it with the source for the installed version
  codex --binary    capture Codex's base instructions inertly (optionally
                    --model) and compare them with the source
  muse --session-log
                    compare the provider-default base instructions recorded in
                    a Muse session log with the source for --version

Captures use a loopback HTTP server that answers every request with an error,
a disposable HOME and a placeholder key: no model request leaves the machine.
A mismatch exits 1 and names the harness, version and changed block indices,
never prompt text or local paths.
"""
import argparse
import http.server
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIRECTORIES = {
    "claude": ROOT / "adapters" / "claude" / "identity-first",
    "codex": ROOT / "adapters" / "codex" / "identity-first",
    "muse": ROOT / "adapters" / "muse" / "identity-first",
}
MEMORY_DIR = re.compile(r"`[^`]*/memory/`")


def sources():
    for harness, directory in DIRECTORIES.items():
        for path in sorted(directory.glob("*.source.json")):
            yield harness, path


def appendix_text(source):
    return "\n\n".join(b.get("appendix", b["text"]) for b in source["blocks"] if b["keep"]).strip() + "\n"


def trims_valid(source):
    """A trim belongs to a kept block and changes it."""
    return all(b["keep"] and b["appendix"] != b["text"] for b in source["blocks"] if "appendix" in b)


def check_static():
    report = {}
    for harness, path in sources():
        source = json.loads(path.read_text(encoding="utf-8"))
        appendix = path.with_name(path.name[: -len(".source.json")] + ".md")
        report[appendix.name] = (appendix.is_file() and trims_valid(source)
                                 and appendix.read_text(encoding="utf-8") == appendix_text(source))
    return report, all(report.values())


def compare(source, captured):
    blocks = [b["text"] for b in source["blocks"]]
    same = "\n\n".join(blocks) == captured
    changed = [i for i, text in enumerate(blocks) if text not in captured]
    return {"equal": same, "missing_blocks": changed,
            "captured_blocks": len(captured.split("\n\n")), "recorded_blocks": len(blocks)}


class Capture(http.server.BaseHTTPRequestHandler):
    bodies = []

    def do_POST(self):
        size = int(self.headers.get("content-length") or 0)
        Capture.bodies.append(json.loads(self.rfile.read(size) or b"{}"))
        self.send_response(400)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"type":"error","error":{"type":"invalid_request_error","message":"capture only"}}')

    def do_GET(self):
        self.send_response(404)
        self.end_headers()

    def log_message(self, *args):
        pass


def captured_requests(command, env_for):
    Capture.bodies = []
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Capture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix="identity-appendix-") as scratch:
            home = Path(scratch) / "home"
            work = Path(scratch) / "work"
            home.mkdir()
            work.mkdir()
            env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(home),
                   **env_for(home, f"http://127.0.0.1:{server.server_port}")}
            subprocess.run(command, cwd=work, env=env, capture_output=True, timeout=120,
                           stdin=subprocess.DEVNULL)
    finally:
        server.shutdown()
    return Capture.bodies


def version_of(binary):
    out = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=30).stdout
    match = re.search(r"(\d+\.\d+\.\d+)", out)
    if not match:
        raise SystemExit("Installed harness version unreadable")
    return match.group(1)


def load_source(harness, name):
    path = DIRECTORIES[harness] / f"{name}.source.json"
    return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else None


def codex_source(version, model):
    """The source captured in this version, or in one whose prompt is the same."""
    found = [json.loads(path.read_text(encoding="utf-8")) for harness, path in sources() if harness == "codex"]
    return next((s for s in found if s["model"] == model and version in (s["version"], *s.get("same_in", []))), None)


def check_claude(binary):
    version = version_of(binary)
    bodies = captured_requests(
        [binary, "-p", "hello", "--max-turns", "1"],
        lambda home, url: {"CLAUDE_CONFIG_DIR": str(home / ".claude"), "ANTHROPIC_BASE_URL": url,
                           "ANTHROPIC_API_KEY": "capture-placeholder", "DISABLE_TELEMETRY": "1",
                           "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"})
    blocks = [b.get("text", "") for b in (bodies[-1].get("system") or [])] if bodies else []
    if not blocks:
        return {"harness": "claude", "version": version, "captured": False}, False
    captured = MEMORY_DIR.sub("`<MEMORY_DIR>`", max(blocks, key=len))
    source = load_source("claude", f"claude-code-{version}")
    if source is None:
        return {"harness": "claude", "version": version, "captured": True, "appendix": "missing"}, False
    result = compare(source, captured)
    return {"harness": "claude", "version": version, **result}, result["equal"]


def check_codex(binary, model):
    version = version_of(binary)

    def env_for(home, url):
        provider = (f'model_provider = "capture"\n[model_providers.capture]\nname = "capture"\n'
                    f'base_url = "{url}/v1"\nwire_api = "responses"\nenv_key = "CAPTURE_KEY"\n'
                    f'request_max_retries = 0\nstream_max_retries = 0\n')
        (home / "config.toml").write_text((f'model = "{model}"\n' if model else "") + provider)
        cache = Path.home() / ".codex" / "models_cache.json"
        if cache.is_file():
            (home / "models_cache.json").write_bytes(cache.read_bytes())
        return {"CODEX_HOME": str(home), "CAPTURE_KEY": "capture-placeholder"}

    bodies = captured_requests([binary, "exec", "--skip-git-repo-check", "-s", "read-only", "hello"], env_for)
    if not bodies:
        return {"harness": "codex", "version": version, "captured": False}, False
    body = bodies[-1]
    developer = [m for m in body.get("input", []) if m.get("role") == "developer" and m.get("type") == "message"]
    captured = "\n".join(c.get("text", "") for c in developer[0]["content"]) if developer else ""
    actual_model = body.get("model")
    source = codex_source(version, actual_model)
    if source is None:
        return {"harness": "codex", "version": version, "model": actual_model, "appendix": "missing"}, False
    result = compare(source, captured)
    return {"harness": "codex", "version": version, "model": actual_model, **result}, result["equal"]


def recorded_base(log):
    found = None

    def walk(node):
        nonlocal found
        if isinstance(node, dict):
            if node.get("base_instructions_source") == "provider_default" and isinstance(node.get("base_instructions"), str):
                found = node["base_instructions"]
            for value in node.values():
                walk(value)
        elif isinstance(node, list):
            for value in node:
                walk(value)

    for line in Path(log).read_text(encoding="utf-8").splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        walk(entry)
        for child in entry.get("children", []) if isinstance(entry, dict) else []:
            try:
                walk(json.loads(child.get("record_json", "{}")))
            except ValueError:
                pass
    return found


def check_muse(log, version, model):
    captured = recorded_base(log)
    if captured is None:
        return {"harness": "muse", "version": version, "captured": False}, False
    source = load_source("muse", f"muse-{version}-{model}")
    if source is None:
        return {"harness": "muse", "version": version, "model": model, "appendix": "missing"}, False
    result = compare(source, captured)
    return {"harness": "muse", "version": version, "model": model, **result}, result["equal"]


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("static")
    claude = sub.add_parser("claude")
    claude.add_argument("--binary", default="claude")
    codex = sub.add_parser("codex")
    codex.add_argument("--binary", default="codex")
    codex.add_argument("--model")
    muse = sub.add_parser("muse")
    muse.add_argument("--session-log", required=True)
    muse.add_argument("--version", required=True)
    muse.add_argument("--model", default="muse-wonder-1.0-contributor")
    args = parser.parse_args(argv)
    if args.command == "static":
        report, ok = check_static()
    elif args.command == "claude":
        report, ok = check_claude(args.binary)
    elif args.command == "codex":
        report, ok = check_codex(args.binary, args.model)
    else:
        report, ok = check_muse(args.session_log, args.version, args.model)
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
