#!/usr/bin/env python3
"""Restart a disposable Gateway while systemd and TeleDaimon retain their sockets.

usage: resident_owner_socket_io.py <telecodex>

It starts transient units: run it under a systemd user manager of its own.
"""
import json
from pathlib import Path
import socket
import subprocess
import sys
import uuid

from tele_daimon_io import WithTeleDaimon

UNTIL_RELEASED = """import sys, time
from pathlib import Path
end = time.monotonic() + 25
while not Path(sys.argv[1]).exists():
    if time.monotonic() >= end: raise SystemExit(9)
    time.sleep(0.02)
"""


def systemctl(*args, **kwargs):
    return subprocess.run(["systemctl", "--user", *args], text=True, capture_output=True, timeout=15, **kwargs)


def property_of(unit, key):
    return systemctl("show", unit, "--property", key, "--value", check=True).stdout.strip()


class Resident(WithTeleDaimon):
    """The Gateway under systemd, which owns its socket."""
    service = None

    def spawn(self):
        unit = "gateway-owner-socket-test-" + uuid.uuid4().hex
        self.service, self.listener = unit + ".service", unit + ".socket"
        self.gate, wait = self.root / "allow-start", self.root / "until_released.py"
        wait.write_text(UNTIL_RELEASED)
        self.gate.touch()
        subprocess.run([
            "systemd-run", "--user", "--unit=" + unit, "--collect",
            "--working-directory=" + str(self.root),
            "--setenv=HOME=" + str(self.root),
            "--setenv=CODEX_HOME=" + str(self.root / "codex-home"),
            f"--property=StandardError=append:{self.root / 'systemd-gateway.log'}",
            f"--property=ExecStartPre=/usr/bin/python3 {wait} {self.gate}",
            f"--socket-property=ListenStream={self.socket}",
            "--socket-property=SocketMode=0600",
            "--socket-property=FileDescriptorName=daimon-owner",
            "--socket-property=RemoveOnStop=yes",
            self.binary, str(self.config),
        ], capture_output=True, text=True, timeout=15, check=True)

    def request(self):
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        client.settimeout(10)
        client.connect(str(self.socket))
        client.sendall(b'{"command":"topics list 1"}\n')
        return client


def answered(client):
    with client, client.makefile("rb") as reply:
        assert json.load(reply)["ok"]


def qualify(binary):
    j = Resident(binary)
    try:
        j.prepare()                 # the configuration and the conversations
        j.stop()
        j.spawn()
        assert property_of(j.listener, "ActiveState") == "active"
        answered(j.request())
        first = int(property_of(j.service, "MainPID"))
        j.start_adapter()
        j.asked()
        projection = j.socket.with_name(j.socket.name + ".projection")
        inodes = j.socket.stat().st_ino, projection.stat().st_ino

        j.gate.unlink()
        systemctl("restart", "--no-block", j.service, check=True)
        j.wait(lambda: property_of(j.service, "SubState") == "start-pre")
        assert int(property_of(j.service, "MainPID")) == 0
        assert property_of(j.listener, "ActiveState") == "active"
        held = j.request()
        update = j.admit("/status@FixtureBot", topic=7)
        j.gate.touch()
        answered(held)
        assert int(property_of(j.service, "MainPID")) not in (0, first)
        j.wait(lambda: j.row("SELECT status FROM incoming_updates WHERE update_id=?", (update,)) == [("handled",)])
        assert j.adapter.poll() is None
        assert (j.socket.stat().st_ino, projection.stat().st_ino) == inodes
        print("PASS systemd retained the owner socket and queued a request across a Gateway restart")
        print("PASS the same TeleDaimon process and projection socket handled the Telegram update")
    finally:
        try:
            j.stop_adapter()
        finally:
            if j.service:
                systemctl("stop", j.listener, j.service)
            j.close()


if __name__ == "__main__":
    qualify(str(Path(sys.argv[1]).resolve()))
