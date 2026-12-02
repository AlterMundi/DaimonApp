"""Run the real Code Mode worker for a disposable live-correction qualification."""
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import uuid
from pathlib import Path


def load_worker(worker):
    spec = importlib.util.spec_from_file_location("console_worker", worker)
    package = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(package)
    return package


def retire(package, topic):
    if not re.fullmatch(r"qualify-[0-9a-f]{12}", topic):
        raise ValueError("Expected the exact disposable console")
    console = package.Console(topic)
    console.stop()
    console.clear_stale_socket()
    shutil.rmtree(console.state, ignore_errors=True)


def main():
    if sys.argv[1] == "--cleanup":
        package = load_worker(Path(sys.argv[2]))
        marker = Path(sys.argv[3])
        if marker.is_file():
            retire(package, marker.read_text())
        return 0
    worker, owner_profile = map(Path, sys.argv[1:3])
    marker = Path(sys.argv[3])
    package = load_worker(worker)
    start = json.loads(sys.stdin.buffer.readline())
    assert start["type"] == "start" and start["nativeGoalCommand"] is True
    profile = json.loads(owner_profile.read_text())
    profile = {key: profile[key] for key in (
        "binary", "home", "model", "effort", "subscriptionEmail",
        "configurationDirectory", "codeMode",
    ) if key in profile}
    assert profile["codeMode"] is True
    topic = "qualify-" + uuid.uuid4().hex[:12]
    profile.update(topicId=topic, workspace=start["workspace"], body=start["body"])
    start["topicId"] = topic
    marker.write_text(topic)

    def finish(_signal, _frame):
        raise SystemExit(1)

    signal.signal(signal.SIGTERM, finish)
    signal.signal(signal.SIGINT, finish)
    with tempfile.TemporaryDirectory(prefix="isolated-claude-owner-") as directory:
        profile_file = Path(directory) / "profile.json"
        profile_file.touch(mode=0o600)
        profile_file.write_text(json.dumps(profile))
        child = subprocess.Popen(
            [sys.executable, "-u", "-B", str(worker), "--profile", str(profile_file)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
        try:
            child.stdin.write((json.dumps(start) + "\n").encode())
            child.stdin.flush()

            def relay():
                try:
                    while data := os.read(sys.stdin.fileno(), 65536):
                        remaining = memoryview(data)
                        while remaining:
                            written = os.write(child.stdin.fileno(), remaining)
                            remaining = remaining[written:]
                    child.stdin.close()
                except (OSError, ValueError):
                    pass

            def collect():
                for line in child.stdout:
                    frame = json.loads(line)
                    if frame["type"] == "steer_reply" or (
                        frame["type"] == "goal_control_result" and frame["phase"] == "applied"
                    ):
                        native = start["freshNativeSessionId"]
                        transcript = package.cmw.workspace_transcript(
                            profile["configurationDirectory"], profile["workspace"], native,
                        )
                        if package.native_code_mode(transcript, native) != "code_mode":
                            child.kill()
                            return
                    sys.stdout.buffer.write(line)
                    sys.stdout.buffer.flush()

            collector = threading.Thread(target=collect)
            collector.start()
            threading.Thread(target=relay, daemon=True).start()
            code = child.wait(timeout=140)
            collector.join(timeout=3)
            return code
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            retire(package, topic)
            marker.unlink(missing_ok=True)


if __name__ == "__main__":
    raise SystemExit(main())
