"""Gateway client API v1: one versioned surface for web, Holodeck and TeleDaimon.

Each client authenticates with its own existing credential (dashboard session,
shared Home browser session or enrolled device grant). The descriptor reports
the operations that credential may use; every route still re-authorizes per
request. A topic's being publishes to its Home through the scoped Home
publisher with a per-topic publisher grant, never a client credential.
"""

import asyncio
import json
import re

from fastapi import HTTPException, Request
from fastapi.responses import JSONResponse, StreamingResponse

from .companion import permitted
from .gateway_local import LocalClient, cursor, parse_cursor, public_page  # noqa: F401  (LocalClient is re-exported)
from .home_publisher import Refusal
from .live import changes

API = "daimon.gateway-client/v1"
# One operation table. A client sees the subset its credential permits; the
# sample path is what the existing permission check evaluates.
ORIGINAL_SAMPLE = "/api/gateway/v1/originals/" + "0" * 8 + "-0000-4000-8000-" + "0" * 12
OPERATIONS = {
    "topic.history": ("GET", "/api/gateway/v1/topics/{topic}/history", "/api/gateway/v1/topics/" + "0" * 24 + "/history"),
    "topic.events": ("GET", "/api/gateway/v1/topics/{topic}/events", "/api/gateway/v1/topics/" + "0" * 24 + "/events"),
    "original.list": ("GET", "/api/gateway/v1/originals", "/api/gateway/v1/originals"),
    "original.submit": ("POST", "/api/gateway/v1/originals", "/api/gateway/v1/originals"),
    "original.receipt": ("GET", "/api/gateway/v1/originals/{original}", ORIGINAL_SAMPLE),
    "original.trace": ("GET", "/api/gateway/v1/originals/{original}/trace", ORIGINAL_SAMPLE + "/trace"),
    "original.updates": ("GET", "/api/gateway/v1/originals/{original}/updates", ORIGINAL_SAMPLE + "/updates"),
    "stream.events": ("GET", "/api/gateway/v1/stream", "/api/gateway/v1/stream"),
    "event.text": ("GET", "/api/gateway/v1/stream/{seq}/text", "/api/gateway/v1/stream/1/text"),
    "topic.list": ("GET", "/api/gateway/v1/topics", "/api/gateway/v1/topics"),
    "topic.commands": ("GET", "/api/gateway/v1/commands", "/api/gateway/v1/commands"),
    "changes": ("GET", "/api/gateway/v1/changes", "/api/gateway/v1/changes"),
    "file.upload": ("POST", "/api/gateway/v1/files", "/api/gateway/v1/files"),
    "voice.submit": ("POST", "/api/gateway/v1/voice", "/api/gateway/v1/voice"),
    "speech.read": ("POST", "/api/gateway/v1/speech", "/api/gateway/v1/speech"),
    "request.list": ("GET", "/api/gateway/v1/requests", "/api/gateway/v1/requests"),
    "request.read": ("GET", "/api/gateway/v1/requests/{request}", "/api/gateway/v1/requests/" + "0" * 32),
    "request.receipt": ("GET", "/api/gateway/v1/requests/{request}/receipt", "/api/gateway/v1/requests/" + "0" * 32 + "/receipt"),
    "request.decide": ("POST", "/api/gateway/v1/requests/{request}", "/api/gateway/v1/requests/" + "0" * 32),
    "alert.list": ("GET", "/api/gateway/v1/alerts", "/api/gateway/v1/alerts"),
    "file.read": ("GET", "/api/gateway/v1/stream/{seq}/files/{sha256}", "/api/gateway/v1/stream/1/files/" + "0" * 64),
}
HOME_OPERATIONS = {
    "home.read": ("GET", "/api/gateway/v1/topics/{topic}/home"),
    "home.publish": ("POST", "/api/gateway/v1/topics/{topic}/home/publications"),
    "home.set-visibility": ("POST", "/api/gateway/v1/topics/{topic}/home/visibility"),
}
PUBLISHER_HEADER = re.compile(r"HomePublisher [A-Za-z0-9_-]{43}")


def home_publisher_request(request):
    """A worker's scoped publisher call: exactly one HomePublisher credential."""
    headers = request.headers.getlist("authorization")
    return (len(headers) == 1 and PUBLISHER_HEADER.fullmatch(headers[0]) is not None
            and re.fullmatch(r"/api/gateway/v1/topics/[a-f0-9]{24}/home(?:/publications|/visibility)?",
                             request.url.path) is not None)


def client_operations(session):
    """Operations the authenticated client credential may use."""
    selected = dict(session)
    if "scope" not in selected:  # The paired human's own dashboard session.
        return sorted(OPERATIONS)
    return sorted(name for name, (method, _, sample) in OPERATIONS.items() if permitted(
        method, sample, selected["scope"], selected.get("artifact_access", False),
        selected.get("alerts_access", False), selected.get("coordination_access", False),
        selected.get("coordination_control_access", False), selected.get("workspace_access", False),
        selected.get("native_decision_access", False)))


def refusal(error):
    return JSONResponse({"schema": API, "ok": False, "reason": error.reason}, status_code=error.status,
                        headers={"Cache-Control": "private, no-store"})


def resume_cursor(value):
    try:
        return parse_cursor(value)
    except ValueError:
        raise HTTPException(400, "Invalid history cursor") from None


def install(app, read_owned_history, db_path, authorize_async=None, home_publisher=None):
    @app.get("/api/gateway/v1")
    async def descriptor(request: Request):
        session = await authorize_async(request)
        app_of = {"person": session["person"]} if dict(session).get("kind") == "app" else {}
        kind = "device" if dict(session).get("_companion_credential") or dict(session).get("kind") == "app" else "browser"
        return JSONResponse({
            "schema": API, "api": 1, "client": {"kind": kind, **app_of},
            "operations": {name: {"method": OPERATIONS[name][0], "path": OPERATIONS[name][1]}
                           for name in client_operations(session)},
            "home_publisher": {"credential": "HomePublisher", "operations": {
                name: {"method": method, "path": path} for name, (method, path) in HOME_OPERATIONS.items()},
                "surfaces": ["web", "holodeck"]},
        }, headers={"Cache-Control": "private, no-store"})

    async def home_call(request, topic, name, inputs):
        if home_publisher is None:
            return refusal(Refusal(404, "home_publisher_not_configured"))
        from starlette.concurrency import run_in_threadpool
        try:
            result = await run_in_threadpool(home_publisher.call, request.headers.get("authorization"),
                                             topic, name, inputs)
        except Refusal as error:
            return refusal(error)
        return JSONResponse({"schema": API, "ok": True, **result}, headers={"Cache-Control": "private, no-store"})

    async def home_body(request):
        try:
            value = json.loads(await request.body())
        except (ValueError, RecursionError):
            raise Refusal(400, "invalid_tool_input") from None
        return value

    @app.get("/api/gateway/v1/topics/{topic}/home")
    async def home_read(request: Request, topic: str):
        return await home_call(request, topic, "read", {})

    @app.post("/api/gateway/v1/topics/{topic}/home/publications")
    async def home_publish(request: Request, topic: str):
        try:
            return await home_call(request, topic, "publish", await home_body(request))
        except Refusal as error:
            return refusal(error)

    @app.post("/api/gateway/v1/topics/{topic}/home/visibility")
    async def home_visibility(request: Request, topic: str):
        try:
            return await home_call(request, topic, "set-visibility", await home_body(request))
        except Refusal as error:
            return refusal(error)

    @app.get("/api/gateway/v1/topics/{topic}/history")
    async def history(request: Request, topic: str, before: str | None = None):
        window = {}
        if before is not None:
            revision, position, scan = resume_cursor(before)
            window.update(revision=revision, before=position, scan=scan)
        page = await read_owned_history(request, topic, **window)
        return JSONResponse(public_page(page), headers={"Cache-Control": "private, no-store"})

    @app.get("/api/gateway/v1/topics/{topic}/events")
    async def events(request: Request, topic: str, after: str | None = None):
        selected = request.headers.get("Last-Event-ID", after)
        revision, position, scan = resume_cursor(selected)
        # Read once before starting the response so an invalid or unauthorized
        # cursor has an ordinary HTTP status and no open event stream.
        await read_owned_history(request, topic, revision=revision, after=position, scan=scan)

        async def stream():
            nonlocal position, scan
            outside_turns = ([], [])
            # This installs the file watch before the first actual catch-up.
            async for _ in changes([db_path()]):
                for _ in range(16):
                    if await request.is_disconnected():
                        return
                    try:
                        page = await read_owned_history(
                            request, topic, revision=revision, after=position, scan=scan
                        )
                    except HTTPException as failure:
                        reason = {401: "auth-required", 403: "auth-required", 409: "resync"}
                        yield f"event: {reason.get(failure.status_code, 'unavailable')}\ndata: {{}}\n\n"
                        return
                    # Console replies and unconfirmed originals have no cursor.
                    latest_outside_turns = (page.get("console_replies", []),
                                            page.get("unconfirmed_items", []))
                    if ((page["after"], page["after_scan"]) != (position, scan)
                            or latest_outside_turns != outside_turns):
                        outside_turns = latest_outside_turns
                        position, scan = page["after"], page["after_scan"]
                        payload = json.dumps(public_page(page), ensure_ascii=False, separators=(",", ":"))
                        yield f'id: {cursor(page, "after")}\nevent: history\ndata: {payload}\n\n'
                    if not page["more"]:
                        yield ": keepalive\n\n"
                        break
                    await asyncio.sleep(0)
                else:
                    yield "event: resync\ndata: {}\n\n"
                    return

        return StreamingResponse(
            stream(), media_type="text/event-stream",
            headers={"Cache-Control": "private, no-store", "X-Accel-Buffering": "no"},
        )
