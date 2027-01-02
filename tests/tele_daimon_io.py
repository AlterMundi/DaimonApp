#!/usr/bin/env python3
"""TeleDaimon as a process of its own beside the Gateway: who asks Telegram,
with which frames, and what the earlier Gateway release answered them. All
identities are synthetic; zero models.

usage: tele_daimon_io.py <telecodex>
"""
from contextlib import contextmanager
import http.client
import http.server
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import threading

from gateway_journey import Gateway


class WithTeleDaimon(Gateway):
    """The Gateway polls nobody: TeleDaimon does, with the token."""
    adapter = adapter_config = observer = None
    observed, previous_gateway = False, False

    def start(self):
        config = self.config.read_text()
        if "external_polling=true" not in config:
            config = config.replace("[telegram]\n", "[telegram]\nexternal_polling=true\nexternal_bot_id=123\n")
        if self.adapter_config is None:
            self.adapter_config = self.root / "adapter.toml"
            self.adapter_config.write_text(config)
            self.adapter_config.chmod(0o600)
        config = re.sub(r"^(?:bot_token(?:_env|_file)?|api_base)=.*\n", "", config, flags=re.M)
        self.config.write_text(config.replace("[telegram]\n", '[telegram]\napi_base="http://127.0.0.1:1"\n'))
        super().start()
        self.wait_control_socket(self.socket)
        self.start_adapter()

    def start_adapter(self):
        if self.observed and self.observer is None:
            adapter_socket = self.root / "adapter-owner.sock"
            config = self.adapter_config.read_text()
            assert f'socket_path="{self.socket}"' in config
            self.adapter_config.write_text(config.replace(f'socket_path="{self.socket}"', f'socket_path="{adapter_socket}"'))
            self.observer = OwnerSocketObserver(self.socket, adapter_socket, previous_gateway=self.previous_gateway)
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.root), "LANG": "C.UTF-8"}
        profile = str(self.adapter_config or self.config)
        gateway = Path(self.binary)
        command = [str(gateway.with_name("teledaimon")), profile] if gateway.name == "daimon-gateway" else [
            self.binary, "--tele-daimon-poll", profile,
        ]
        self.poll_offsets = getattr(self, "poll_offsets", [])
        asked = len(self.poll_offsets)
        self.adapter = subprocess.Popen(
            command, cwd=self.root, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        )
        # One that is told to end before it asks for the first time ends by the signal and not by itself.
        self.wait(lambda: len(self.poll_offsets) > asked or self.adapter.poll() is not None)

    def stop_adapter(self):
        if self.adapter is None:
            return
        adapter, self.adapter = self.adapter, None
        if adapter.poll() is None:
            adapter.send_signal(signal.SIGINT)
        try:
            _, error = adapter.communicate(timeout=8)
        except subprocess.TimeoutExpired:
            adapter.kill()
            adapter.communicate(timeout=8)
            raise
        assert adapter.returncode == 0, error

    def stop(self):
        try:
            self.stop_adapter()
        finally:
            super().stop()

    def close(self):
        try:
            super().close()
        finally:
            if self.observer is not None:
                self.observer.close()

    def asked(self, text='A question', topic=7, **more):
        """A message where no entry has the conversation: it is kept in the journal, and the Gateway says so itself."""
        update = self.admit(text, topic=topic, **more)
        self.wait(lambda: self.row("SELECT status FROM incoming_updates WHERE update_id=?", (update,)) == [("journaled",)])
        return update


@contextmanager
def distinct_adapter_endpoint(journey):
    j = journey
    observed = []

    class AdapterAPI(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            method = self.path.rsplit("/", 1)[-1]
            content_type = self.headers.get("Content-Type", "application/json")
            received = data if self.headers.get_content_maintype() == "multipart" else json.loads(data or b"{}")
            observed.append((method, received))
            self.forward(data, {"Content-Type": content_type})

        def forward(self, data, headers):
            conn = http.client.HTTPConnection("127.0.0.1", j.telegram.server_port, timeout=10)
            try:
                conn.request(self.command, self.path, data, headers)
                reply = conn.getresponse()
                self.reply(reply.status, reply.read())
            finally:
                conn.close()

        def reply(self, status, body):
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def log_message(self, *_):
            pass

    relay = http.server.ThreadingHTTPServer(("127.0.0.1", 0), AdapterAPI)
    thread = threading.Thread(target=relay.serve_forever, daemon=True)
    thread.start()
    try:
        base = j.config.read_text()
        j.adapter_config = j.root / "adapter.toml"
        j.adapter_config.write_text(base.replace("[telegram]\n", "[telegram]\nexternal_polling=true\n")
                                    .replace(f":{j.telegram.server_port}", f":{relay.server_port}"))
        j.adapter_config.chmod(0o600)
        yield observed
    finally:
        relay.shutdown()
        relay.server_close()
        thread.join(timeout=5)


GATEWAY_CLIENT = "daimon.gateway-client/v1"


class OwnerSocketObserver:
    """Stands between TeleDaimon and the Gateway owner socket and records each
    request it relays. With previous_gateway it answers exactly as the previous
    Gateway release does: a Ready carrying a field that release does not know
    is refused before the Gateway sees it."""

    def __init__(self, gateway_socket, adapter_socket, *, previous_gateway=False):
        self.gateway_socket, self.adapter_socket = str(gateway_socket), str(adapter_socket)
        self.previous_gateway = previous_gateway
        self.seen, self.offers, self.deliveries, self.failures = [], [], [], []
        self.listeners = []
        # Gateway opens projections at its own socket path; TeleDaimon binds
        # beside the socket it was configured with.
        self.listen(self.adapter_socket, self.control)
        self.listen(self.gateway_socket + ".projection",
                    lambda client: self.pipe(client, self.adapter_socket + ".projection", b""))

    def listen(self, path, handler):
        server = socket.socket(socket.AF_UNIX)
        server.bind(path)
        os.chmod(path, 0o600)
        server.listen(16)
        self.listeners.append(server)

        def accept():
            while True:
                try:
                    client, _ = server.accept()
                except OSError:
                    return
                threading.Thread(target=handler, args=(client,), daemon=True).start()
        threading.Thread(target=accept, daemon=True).start()

    def control(self, client):
        # A thread's own failure reaches nobody: the test asks for it.
        try:
            self.relay(client)
        except OSError:
            client.close()
        except Exception as error:
            self.failures.append(repr(error))
            client.close()

    def relay(self, client):
        with client.makefile("rb") as stream:
            line = stream.readline()
        if not line:
            client.close()
            return
        request = json.loads(line)
        frame = request.get("gateway_client")
        if frame and frame["operation"].startswith("delivery."):
            assert frame["api"] == GATEWAY_CLIENT
            self.deliveries.append(frame["operation"])
            if self.previous_gateway:
                client.sendall(b'{"ok":false,"error":"Invalid control request"}\n')
                client.close()
                return
        elif frame:
            assert frame["api"] == GATEWAY_CLIENT
            assert frame["operation"] == "original.submit", frame["operation"]
            assert frame["original"]["id"] == f"telegram:{frame['original']['update']['update_id']}"
            self.seen.append(frame["operation"])
            if self.previous_gateway:
                self.seen.append("unexpected")
        else:
            ingress = request["telegram_ingress"]
            advertised = "gateway_client" in ingress
            self.seen.append(ingress["operation"] + ("+v1" if advertised else ""))
            if self.previous_gateway and advertised:
                client.sendall(b'{"ok":false,"error":"Invalid Telegram ingress request"}\n')
                client.close()
                return
        self.pipe(client, self.gateway_socket, line)

    def pipe(self, client, target, first):
        upstream = socket.socket(socket.AF_UNIX)
        upstream.connect(target)
        upstream.sendall(first)

        def copy(source, sink, observe):
            buffered = b""
            try:
                while data := source.recv(65536):
                    if observe and b"\n" not in buffered:
                        buffered += data
                        if b"\n" in buffered:
                            reply = json.loads(buffered.split(b"\n", 1)[0])
                            offer = (reply.get("result") or {}).get("gateway_client")
                            if offer:
                                self.offers.append(offer)
                    sink.sendall(data)
            except OSError:
                pass
            finally:
                try:
                    sink.shutdown(socket.SHUT_WR)
                except OSError:
                    pass
        replies = threading.Thread(target=copy, args=(upstream, client, bool(first)), daemon=True)
        replies.start()
        copy(client, upstream, False)
        replies.join(timeout=30)
        client.close(); upstream.close()

    def close(self):
        for server in self.listeners:
            server.close()


def asks_by_its_own_endpoint(binary):
    """What the Gateway says in Telegram goes out by TeleDaimon alone."""
    j = WithTeleDaimon(binary)
    j.flag(j.root / "flag.sqlite")
    with distinct_adapter_endpoint(j) as observed:
        try:
            j.prepare()
            before = len(observed)
            j.asked()
            j.wait(lambda: any(method == "sendMessage" and payload["message_thread_id"] == 7 for method, payload in observed[before:]))
            print("PASS what the Gateway says of a message is told in Telegram by TeleDaimon's endpoint alone")
        finally:
            j.close()


def negotiation(binary, *, previous_gateway):
    """TeleDaimon submits each original as v1 original.submit, and asks as
    before where the Gateway is of the earlier release."""
    j = WithTeleDaimon(binary)
    j.observed, j.previous_gateway = True, previous_gateway
    j.flag(j.root / "flag.sqlite")
    try:
        j.prepare()
        with j.lock:
            first = j.admit("An original", topic=7)
            again = json.loads(json.dumps(j.updates[-1]))
        j.wait(lambda: j.row("SELECT 1 FROM incoming_updates WHERE update_id=?", (first,)) == [(1,)])
        with j.lock:
            j.updates.append(again)
        j.asked()
        assert j.row("SELECT COUNT(*) FROM incoming_updates WHERE update_id=?", (first,)) == [(1,)]
        seen = j.observer.seen
        assert not j.observer.failures, j.observer.failures
        assert "delivery.open" in j.observer.deliveries, j.observer.deliveries
        if previous_gateway:
            assert "original.submit" not in seen and "unexpected" not in seen, seen
            assert seen.count("admit") >= 3 and not j.observer.offers, seen
            print("PASS TeleDaimon falls back to legacy Admit against the previous Gateway's answers")
        else:
            assert "admit" not in seen and seen.count("original.submit") >= 3, seen
            assert j.observer.offers and all(offer == {"api": GATEWAY_CLIENT, "operations": ["original.submit"]} for offer in j.observer.offers)
            print("PASS TeleDaimon submits Telegram originals as daimon.gateway-client/v1 original.submit")
    finally:
        j.close()


if __name__ == "__main__":
    telecodex = str(Path(sys.argv[1]).resolve())
    asks_by_its_own_endpoint(telecodex)
    negotiation(telecodex, previous_gateway=False)
    negotiation(telecodex, previous_gateway=True)
