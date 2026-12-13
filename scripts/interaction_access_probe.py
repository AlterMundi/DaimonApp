#!/usr/bin/env python3
"""Check the public Conversation entry, Home sign-in routes and anonymous fence."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import http.client
from html.parser import HTMLParser
import json
import re
import secrets
import signal
import ssl
import time
import urllib.error
import urllib.parse
import urllib.request

MAX_TARGETS = 16
ENTRY = "/interaction/"
ACCESS = ENTRY + "api/interaction/access"
ENTRY_ASSETS = {"/access-client.js", "assets/app.js", "assets/conversation.js"}
JAVASCRIPT_TYPES = {"application/javascript", "text/javascript"}
UNAUTHENTICATED = {
    "Open the dashboard from this bot in Telegram",
    "Shared browser sign-in required",
}
BINDING_FAILURES = {
    "Receiving control binding changed; operator must requalify Sessions": "receiver_binding_changed",
    "Alerts receiving binding changed; operator must requalify Sessions": "alerts_binding_changed",
}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class OriginConnection:
    """Reuse one keep-alive connection for every request of one origin's pass.

    A pass makes eight sequential requests. Opening a TCP and TLS session for
    each costs several round trips per request, so a distant Home spent most
    of its bounded pass in handshakes and a single lost SYN could exhaust it.
    Redirects are never followed and no proxy is used.
    """

    def __init__(self, origin):
        parts = urllib.parse.urlsplit(origin)
        if parts.scheme not in ("http", "https") or not parts.hostname or parts.path not in ("", "/"):
            raise ValueError("origin required")
        self.origin = origin.rstrip("/")
        self.secure = parts.scheme == "https"
        self.host, self.port = parts.hostname, parts.port
        self.connection = None
        self.reused = False

    def open(self, request, timeout):
        url = request.full_url
        if not url.startswith(self.origin + "/"):
            raise ValueError("request outside the probed origin")
        target = url[len(self.origin):]
        headers = dict(request.header_items())
        try:
            return self._send(target, headers, timeout)
        except (http.client.RemoteDisconnected, ConnectionResetError, BrokenPipeError):
            # The server may close an idle kept-alive connection; retry once
            # on a fresh one, never on a connection that was just opened.
            if not self.reused:
                raise
            self.close()
            return self._send(target, headers, timeout)

    def _send(self, target, headers, timeout):
        if self.connection is None:
            if self.secure:
                self.connection = http.client.HTTPSConnection(
                    self.host, self.port, timeout=timeout, context=ssl.create_default_context())
            else:
                self.connection = http.client.HTTPConnection(self.host, self.port, timeout=timeout)
            self.reused = False
        else:
            self.reused = True
        self.connection.timeout = timeout
        if self.connection.sock is not None:
            self.connection.sock.settimeout(timeout)
        try:
            self.connection.request("GET", target, headers=headers)
            return KeptResponse(self, self.connection.getresponse())
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.connection is not None:
            self.connection.close()
            self.connection = None


class KeptResponse:
    """The response fields the probe reads; unread bodies drop the connection."""

    def __init__(self, owner, response):
        self.owner = owner
        self.response = response
        self.code = response.status
        self.headers = response.headers

    def read(self, limit):
        return self.response.read(limit)

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        if not self.response.isclosed():
            # Unread bytes would desynchronize the next request.
            self.owner.close()
        return False


class EntryScripts(HTMLParser):
    def __init__(self):
        super().__init__()
        self.shared = False
        self.paths = {}

    def handle_starttag(self, tag, attributes):
        attrs = dict(attributes)
        if tag == "html":
            self.shared = attrs.get("data-shared-auth") == "true"
        if tag == "script" and isinstance(attrs.get("src"), str):
            path, _, query = attrs["src"].partition("?")
            if path in ENTRY_ASSETS:
                self.paths[path] = query


def read_response(opener, url, accept, limit):
    """Read one full response for the existing maintenance guard."""
    status, media, body, _ = read_probe_response(opener, url, accept, limit, time.monotonic() + 5)
    return status, media, body


def read_probe_response(opener, url, accept, limit, deadline, *, prefix_only=False, synthetic_session=False):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    headers = {"Accept": accept, "Cache-Control": "no-cache"}
    if prefix_only:
        headers["Range"] = f"bytes=0-{limit - 1}"
    if synthetic_session:
        # An unissued token exercises the App-to-Home path. Never read or
        # send existing credentials, and never follow a redirect with it.
        headers["Cookie"] = "__Host-home=" + secrets.token_urlsafe(32)
    request = urllib.request.Request(url, headers=headers)
    try:
        response = opener.open(request, timeout=min(5, remaining))
    except urllib.error.HTTPError as error:
        response = error
    with response:
        return (response.code, response.headers.get_content_type(),
                response.read(limit if prefix_only else limit + 1), response.headers.get("ETag"))


def entry_ready(opener, origin, body, deadline):
    shell = EntryScripts()
    shell.feed(body.decode("utf-8", errors="replace"))
    if not shell.shared or shell.paths.keys() != ENTRY_ASSETS:
        return False
    for path, query in shell.paths.items():
        if query and not re.fullmatch(r"v=[a-f0-9]{16}", query):
            return False
        asset = origin + (path if path.startswith("/") else ENTRY + path)
        status, media, content, etag = read_probe_response(opener, asset + ("?" + query if query else ""),
                                                           "text/javascript", 256, deadline, prefix_only=True)
        if status not in (200, 206) or media not in JAVASCRIPT_TYPES or not content:
            return False
        if query and etag != '"' + query[2:] + '"':
            return False
    return True


def sign_in_ready(opener, origin, deadline):
    def read(path, expected_status, *, synthetic_session=False):
        status, media, body, _ = read_probe_response(
            opener, origin + path, "application/json", 4096, deadline,
            synthetic_session=synthetic_session)
        if status != expected_status or media != "application/json" or len(body) > 4096:
            return {}
        try:
            value = json.loads(body)
        except (ValueError, RecursionError):
            return {}
        return value if isinstance(value, dict) else {}

    status = read("/access/status", 200)
    if (status.get("contract") != "dm.home-browser/v1"
            or status.get("shared_login") is not True
            or status.get("signed_in") is not False):
        return "status_unavailable"
    identity = read("/access/identity", 401)
    if identity.get("detail") != "human_browser_required":
        return "identity_unavailable"
    rejected = read(ACCESS, 401, synthetic_session=True)
    if rejected.get("detail") != "Sign in to your conversation":
        return "app_identity_unavailable"
    return "ready"


def probe(origin):
    opener = OriginConnection(origin)
    try:
        return probe_with(opener, origin)
    finally:
        opener.close()


def probe_with(opener, origin):
    deadline = time.monotonic() + 7
    status = None
    try:
        status, media, body, _ = read_probe_response(opener, origin + ACCESS, "application/json", 4096, deadline)
        detail = None
        if media == "application/json" and len(body) <= 4096:
            try:
                value = json.loads(body)
                if isinstance(value, dict) and isinstance(value.get("detail"), str):
                    detail = value["detail"]
            except (ValueError, RecursionError):
                pass
        if status == 503 and detail in BINDING_FAILURES:
            return {"origin": origin, "state": BINDING_FAILURES[detail], "access_status": status}
        if status != 401 or detail not in UNAUTHENTICATED:
            return {"origin": origin, "state": "unexpected_access_response", "access_status": status}
        entry_url = origin + ENTRY + "?view=conversation&client=standalone"
        entry_status, media, body, _ = read_probe_response(opener, entry_url, "text/html", 16384, deadline)
        entry_ok = entry_status == 200 and media == "text/html" and entry_ready(opener, origin, body, deadline)
        sign_in = sign_in_ready(opener, origin, deadline) if entry_ok else None
        ready = sign_in == "ready"
        return {"origin": origin, "state": "ready" if ready else "unexpected_entry_response",
                "access_status": status, "entry_status": entry_status,
                **({"sign_in": sign_in} if sign_in is not None else {})}
    except (OSError, ValueError, http.client.HTTPException):
        return {"origin": origin, "state": "transport_unavailable", "access_status": status}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("origins", nargs="+", help="Existing trusted Home HTTPS origins")
    args = parser.parse_args()
    if (not 1 <= len(args.origins) <= MAX_TARGETS or len(set(args.origins)) != len(args.origins)
            or any(not re.fullmatch(r"https://[a-z0-9-]{1,63}\.dmn\.homes", url)
                   for url in args.origins)):
        parser.error("Select up to 16 distinct trusted Home HTTPS origins")
    # Bound the entire pass even when a server keeps sending partial bytes.
    signal.alarm(45)
    try:
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = list(pool.map(probe, args.origins))
    finally:
        signal.alarm(0)
    print(json.dumps({"schema": "daimonapp.conversation-access-observation/v1",
                      "scope": "anonymous_public_entry", "receivers": results}, sort_keys=True))
    return 0 if all(result["state"] == "ready" for result in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
