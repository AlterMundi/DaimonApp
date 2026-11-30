"""Versioned client projection over the existing owned session reader."""

import asyncio
import json
import re

from fastapi import HTTPException, Request
from fastapi.responses import JSONResponse, StreamingResponse

from .live import changes


def resume_cursor(value):
    match = re.fullmatch(r"([a-f0-9]{64}):([0-9]{1,19}):(0|1)", value or "")
    if match is None or int(match[2]) >= 2**63:
        raise HTTPException(400, "Invalid history cursor")
    return match[1], int(match[2]), match[3] == "1"


def cursor(page, direction):
    return f"{page['revision']}:{page[direction]}:{int(page[direction + '_scan'])}"


def public_page(page):
    return {
        "schema": "daimon.gateway-history/v1",
        "items": page["items"],
        "pending_items": page.get("pending_items", []),
        "earlier": cursor(page, "before") if page["has_earlier"] else None,
        "resume": cursor(page, "after"),
        "more": page["more"],
    }


def install(app, read_owned_history, db_path):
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
                    if (page["after"], page["after_scan"]) != (position, scan):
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
