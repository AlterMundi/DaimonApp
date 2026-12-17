#!/usr/bin/env python3
"""Forward a persistent console's complete replies that no Gateway turn answers.

Runs beside the console (same systemd unit). Outside a Gateway turn each
finished assistant reply (end_turn, main thread) is posted to the topic through
Gateway's owner control, with the message uuid as dedup source. While a turn is
active (`turn-active` exists) the worker owns only the turn's answer: every
complete reply that later text superseded (a native goal continuation, a
background notification or a queued prompt kept working after it) is listed by
the worker in `interim-replies` and posted here as its own message. The
cursor waits at a reply the worker has not settled yet; once the turn closed,
an unlisted reply among the turn's own rows (`turn-rows`) was its answer and is
skipped.

Delivery accounting: the cursor advances past a reply only after Gateway
accepted every part of it. A refused or unreachable post keeps the reply
pending (also if a Gateway turn starts meanwhile) and is retried with a
bounded backoff; Gateway deduplicates by source, so a retry after a lost
acknowledgement cannot publish twice. A reply longer than one console output
is sent whole, as ordered parts with their own derived sources.

Repetition guard: when Gateway answers a post with `loop_stop` (the topic
kept sending the same reply, see docs/repetition-guard.md), the reply is
retained there but not published, and the forwarder stops this console's
loop natively: its interrupt key while Claude works, then `/goal clear`. It
reports what the transcript confirmed through `topics loop-stop`. Nothing
else is typed and nothing outside this console is touched.

Explicit progress updates: a closed "[Gateway update] … [Gateway end update]"
block in a main-thread message that calls a tool is posted once as its own
message, its source derived from the native message uuid and the block index.
Other text beside a tool call is never posted, except the first words of a turn
a paired human original opened: the worker records the opening before it types
the original (`first-words-<turn>.json`), and this forwarder finds the words in
the transcript and posts them once (first_words_step).

With the account pool file as a sixth argument it also records every typed
provider refusal in the transcript for the slot the console runs on, also
while no Gateway turn is collecting (a native goal or a queued reply that
continues after a turn closed).
"""
import base64
import collections
import fcntl
import functools
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
import uuid
from datetime import datetime
from pathlib import Path

# Gateway's owner control accepts at most this many characters per output.
PART_CHARS = 4000
FIRST_RETRY_SECONDS = 2
MAX_RETRY_SECONDS = 60


def transcript(state):
    try:
        return Path((state / "transcript-path").read_text().strip())
    except FileNotFoundError:
        return None


def load_state(cursor_file, path):
    """The cursor belongs to one transcript; another transcript starts at its end."""
    try:
        saved = json.loads(cursor_file.read_text())
        if isinstance(saved, dict) and saved.get("path") == str(path):
            offset = int(saved["offset"])
            pending = saved.get("pending")
            return {"path": str(path), "offset": offset,
                    "scanned": max(offset, int(saved.get("scanned", offset))),
                    "pending": pending if isinstance(pending, str) else None,
                    "done": int(saved.get("done", 0)) if isinstance(pending, str) else 0,
                    "prompt": saved.get("prompt") is True}
    except (FileNotFoundError, ValueError, KeyError, TypeError):
        pass
    end = path.stat().st_size if path and path.exists() else 0
    return {"path": str(path), "offset": end, "scanned": end, "pending": None, "done": 0, "prompt": False}


def load_cursor(cursor_file, path):
    return load_state(cursor_file, path)["offset"]


def save_state(cursor_file, cursor):
    temporary = cursor_file.with_name(cursor_file.name + ".tmp")
    temporary.write_text(json.dumps(cursor))
    os.replace(temporary, cursor_file)


def load_pooler():
    spec = importlib.util.spec_from_file_location("claude_account_pool", Path(__file__).with_name("account-pool.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def record_limits(pool_file, path, rows, pooler=None):
    """Record typed refusals of these rows for the slot owning this transcript; never raises."""
    if not pool_file:
        return 0
    recorded = 0
    try:
        pooler = pooler or load_pooler()
        pool = pooler.load_pool(pool_file)
        # <config>/projects/<workspace>/<native>.jsonl: the slot's configuration directory.
        directory = str(Path(path).parent.parent.parent)
        for row in rows:
            if pooler.transcript_limit(row) is not None:
                recorded += bool(pooler.record_transcript_limit(pool, row, directory=directory))
    except Exception:  # noqa: BLE001 - accounting never stops forwarding
        pass
    return recorded


def reply_text(row):
    """The visible text of a finished main-thread reply, or None."""
    if not isinstance(row, dict):
        return None
    message = row.get("message") or {}
    if row.get("type") != "assistant" or row.get("isSidechain") or message.get("stop_reason") != "end_turn":
        return None
    text = "".join(item.get("text", "") for item in message.get("content", [])
                   if isinstance(item, dict) and item.get("type") == "text").strip()
    return text if text and row.get("uuid") else None


def split_reply(text, limit=PART_CHARS):
    """Ordered parts within the control bound, cut at a line or word when possible."""
    parts = []
    rest = text
    while len(rest) > limit:
        window = rest[:limit]
        cut = window.rfind("\n")
        if cut < limit // 2:
            cut = window.rfind(" ")
        if cut < limit // 2:
            cut = limit
        head, rest = rest[:cut].rstrip(), rest[cut:].lstrip()
        if head:
            parts.append(head)
    if rest.strip():
        parts.append(rest)
    return parts


def part_sources(source, count):
    """Part 0 keeps the native message uuid; later parts get stable derived uuids."""
    try:
        namespace = uuid.UUID(source)
    except ValueError:
        namespace = uuid.uuid5(uuid.NAMESPACE_URL, source)
    return [source] + [str(uuid.uuid5(namespace, f"part-{index}")) for index in range(1, count)]


def post(gateway, config, chat, thread, source, text, meta=""):
    """(accepted, Gateway's reply): accepted only when the owner control took the output.

    `meta` tells the repetition guard when the model produced the reply, which
    reply a later part belongs to and whether someone typed in the console.
    """
    body = base64.b64encode(text.encode()).decode()
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "console-output",
                                 chat, thread, source, body, *([meta] if meta else [])],
                                capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return False, {}
    try:
        reply = json.loads(result.stdout or b"{}")
    except ValueError:
        reply = {}
    return result.returncode == 0, reply if isinstance(reply, dict) else {}


# The native stop of a looping console (repetition guard).
LOOP_STOP_ATTEMPTS = 3
INTERRUPT_WAIT_SECONDS = 10
CLEAR_WAIT_SECONDS = 15


COMMAND_PREFIXES = ("<command-", "<local-command", "Stop hook feedback", "[Request interrupted")


def typed_prompt(row):
    """A prompt someone typed into the console itself (not a hook, tool result or command)."""
    if not isinstance(row, dict) or row.get("type") != "user" or row.get("isMeta") or row.get("isSidechain"):
        return False
    content = (row.get("message") or {}).get("content")
    if isinstance(content, list):
        content = "".join(item.get("text", "") for item in content
                          if isinstance(item, dict) and item.get("type") == "text")
    return isinstance(content, str) and bool(content.strip()) and not content.lstrip().startswith(COMMAND_PREFIXES)


def produced_at(row):
    """UTC seconds the transcript recorded for a row, or None."""
    try:
        return int(datetime.fromisoformat(row["timestamp"].replace("Z", "+00:00")).timestamp())
    except (KeyError, TypeError, ValueError, AttributeError):
        return None


def prompt_after(path, offset):
    """Whether someone typed a prompt in the console after `offset`."""
    try:
        with open(path, "rb") as stream:
            stream.seek(offset)
            raw = stream.read(4 * 1024 * 1024)
    except (OSError, TypeError):
        return False
    for line in raw.splitlines():
        try:
            if typed_prompt(json.loads(line)):
                return True
        except ValueError:
            continue
    return False


def goal_cleared_after(path, offset):
    """Whether the transcript recorded a cleared native goal after `offset`."""
    try:
        with open(path, "rb") as stream:
            stream.seek(offset)
            raw = stream.read(4 * 1024 * 1024)
    except OSError:
        return False
    for line in raw.splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        status = row.get("attachment") if isinstance(row, dict) else None
        if (isinstance(status, dict) and row.get("type") == "attachment" and not row.get("isSidechain")
                and status.get("type") == "goal_status" and status.get("sentinel") is True
                and status.get("met") is True and not status.get("failed")):
            return True
    return False


def stop_native_goal(state, console=None, clock=time.monotonic, sleep=time.sleep):
    """Interrupt this console if it is working, then type /goal clear.

    Each keystroke is typed while holding the console's writer lock, right
    after checking that no Gateway turn owns the console and nobody typed in
    it; the waits in between hold no lock. Returns "cleared" when the
    transcript confirms it, "busy" when a turn or a person has the console
    (nothing more is typed), else "uncertain".
    """
    path = transcript(state)
    offset = path.stat().st_size if path and path.exists() else 0

    def owned():
        return (state / "turn-active").exists() or (path is not None and prompt_after(path, offset))

    def press(action):
        with writer_lease(state) as held:
            if not held or owned():
                return False
            action()
            return True

    if owned():
        return "busy"
    console = console or load_console().Console(state.name)
    if not console.server_alive():
        return "uncertain"
    if console.working():
        if not press(lambda: console.key("Escape")):
            return "busy"
        deadline = clock() + INTERRUPT_WAIT_SECONDS
        while console.working() and clock() < deadline:
            sleep(.3)
    if not press(lambda: console.command("/goal clear")):
        return "busy"
    deadline = clock() + CLEAR_WAIT_SECONDS
    while clock() < deadline:
        if path and goal_cleared_after(path, offset):
            return "cleared"
        sleep(.5)
    return "uncertain"


def report_stop(gateway, config, chat, thread, trip, phase):
    try:
        subprocess.run([gateway, "--control", config, "topics", "loop-stop", chat, thread, trip, phase],
                       capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        pass


def handle_loop_stop(state, reply, chat, thread, gateway, config, stopper=None, reporter=None):
    """Stop the loop Gateway named, at most LOOP_STOP_ATTEMPTS times per episode."""
    trip = (reply.get("loop_stop") or {}).get("trip") if isinstance(reply.get("loop_stop"), dict) else None
    if not isinstance(trip, str):
        return None
    record = state / "loop-stop"
    try:
        done = json.loads(record.read_text())
    except (FileNotFoundError, ValueError):
        done = {}
    if done.get("trip") != trip:
        done = {"trip": trip, "attempts": 0, "phase": None}
    if done["phase"] == "cleared" or done["attempts"] >= LOOP_STOP_ATTEMPTS:
        return done["phase"]
    done["attempts"] += 1
    stopper, reporter = stopper or stop_native_goal, reporter or report_stop
    try:
        phase = stopper(state)
    except Exception:  # noqa: BLE001 - the guard never stops forwarding
        phase = "uncertain"
    done["phase"] = phase
    record.write_text(json.dumps(done))
    reporter(gateway, config, chat, thread, trip, phase)
    return phase


INTERIM_REPLIES = "interim-replies"
UPDATE_OPEN = "[Gateway update]"
UPDATE_CLOSE = "[Gateway end update]"
UPDATE_BLOCK = re.compile(r"^[ \t]*\[Gateway update\][ \t]*\n(.*?)^[ \t]*\[Gateway end update\][ \t]*(?:\n|\Z)",
                          re.M | re.S)


def update_blocks(text):
    """(updates, rest): the closed [Gateway update] blocks of `text` in order and
    the text around them. An unclosed block stays in `rest`."""
    if not isinstance(text, str) or UPDATE_OPEN not in text:
        return [], text or ""
    updates = [found.strip() for found in UPDATE_BLOCK.findall(text)]
    rest = re.sub(r"\n{3,}", "\n\n", UPDATE_BLOCK.sub("", text)).strip()
    return [update for update in updates if update], rest


def tool_use_text(row):
    """The text of a main-thread message that calls a tool, or None."""
    if not isinstance(row, dict) or row.get("type") != "assistant" or row.get("isSidechain") or not row.get("uuid"):
        return None
    message = row.get("message") or {}
    if message.get("stop_reason") != "tool_use" or not isinstance(message.get("content"), list):
        return None
    return "".join(item.get("text", "") for item in message["content"]
                   if isinstance(item, dict) and item.get("type") == "text")


def progress_updates(row):
    """The explicit progress updates a main-thread message that calls a tool
    wrote for the human, or []. Other text beside a tool call (narration) is
    never published; a finished reply (end_turn) is published whole."""
    return update_blocks(tool_use_text(row) or "")[0]


def update_sources(source, count):
    """One stable source per update block of a native message: Gateway
    deduplicates by it, so an update is published once however often it is read."""
    try:
        namespace = uuid.UUID(source)
    except ValueError:
        namespace = uuid.uuid5(uuid.NAMESPACE_URL, source)
    return [str(uuid.uuid5(namespace, f"update-{index}")) for index in range(count)]


def interim_replies(state):
    """source -> verdict: the worker's verdict on complete replies inside a turn.

    True publishes the reply, False passes it (already published), and a string
    is the text to publish instead: what follows a marked reply the worker
    published on its own."""
    found = {}
    try:
        lines = (state / INTERIM_REPLIES).read_text().splitlines()
    except (FileNotFoundError, NotADirectoryError):
        return found
    for line in lines:
        try:
            item = json.loads(line)
        except ValueError:
            continue  # A line the worker is still writing is read next pass.
        if isinstance(item, dict) and isinstance(item.get("source"), str):
            text = item.get("text")
            published = item.get("publish") is True
            found[item["source"]] = text if published and isinstance(text, str) and text.strip() else published
    return found


RETAINED = ("new", "same")


def receipt(result):
    """What Gateway says it did with one output: "new" or "same" (it holds it),
    "suppressed", "empty" (nothing to publish), "none" (not retained),
    "running" (the turn's worker still owns this steer's reply), or None without
    a receipt: not reached, or an answer that does not say. A zero exit status
    alone is no receipt."""
    ok, reply = result if isinstance(result, tuple) else (result, {})
    if not ok or not isinstance(reply, dict):
        return None
    if reply.get("suppressed") is True:
        return "suppressed"
    if reply.get("receipt") in (*RETAINED, "empty", "none", "running"):
        return reply["receipt"]
    return "new" if reply.get("queued") is True else None


OPENING_TTL_SECONDS = 24 * 3600
REFUSED_REPLY_SECONDS = 60
UNHEARD_NOTICE = "[Sistema] Tu mensaje llegó y la sesión está trabajando, pero todavía no respondió."


def complete_rows(stream, budget):
    """The complete lines from the stream's position, until `budget` bytes are
    read: at least the next one, whatever its size, so a cursor never stalls.
    A line still being written is left for later."""
    while budget > 0 and (line := stream.readline()).endswith(b"\n"):
        budget -= len(line)
        yield line


def save_opening(path, record):
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    fd = os.open(temporary, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as out:
        out.write(json.dumps(record))
    os.replace(temporary, path)


def find_first_words(state, record, running=None):
    """Follow an opening's transcript from its prompt to its first visible text.

    Sets `pieces` ([source, first source, text], to post), `replies` ([steer,
    source, text]: marked replies the worker publishes, until Gateway says it
    holds them), `answered` (the human gets the text another way) or
    `superseded` (a later message of the human opened its own turn). A
    session's input read before the first words leaves their audience
    undecided: `audience` becomes "withheld", and from then on only an explicit
    progress update is for the human. Text withheld this way answers nothing,
    so the search goes on. Everything comes from the transcript: it does not
    matter whether the console worker still lives.

    Returns True only when it read the transcript to its very end and found
    nothing: a file that cannot be opened or read, is shorter than the offset
    or ends in a row still being written says nothing about what it holds."""
    try:
        with open(record["transcript"], "rb") as stream:
            _find_first_words(stream, state, record, running)
            return record["offset"] == os.fstat(stream.fileno()).st_size and not opening_found(record)
    except OSError:
        return False


def opening_found(record):
    return any(record.get(key) for key in ("pieces", "replies", "answered", "superseded"))


def _find_first_words(stream, state, record, running):
    guard, turn = _guard(), record["turn"]
    stream.seek(record["offset"])
    for line in complete_rows(stream, float("inf")):
        record["offset"] += len(line)
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if not isinstance(row, dict) or row.get("isSidechain"):
            continue
        prompt = guard._prompt_text(row)
        if prompt and prompt.strip():
            packets = guard.gateway_packets(prompt)
            ours = next((index for index, (sid, _) in enumerate(packets) if sid == turn), None)
            if ours is not None:
                record["root"] = True
            if not record.get("root"):
                continue
            for index, (sid, body) in enumerate(packets):
                if index == ours:
                    continue
                if not guard.human_body(body):
                    record["audience"] = "withheld"
                elif guard.opening_path(state, sid).exists() and (ours is None or index > ours):
                    record["superseded"] = True
                else:
                    record.setdefault("steers", []).append(sid)
            if (not packets and row.get("type") == "user" and running != turn
                    and (guard.human_prompt(row) or prompt.lstrip().startswith("<command-"))):
                record["superseded"] = True  # Typed in the console after this turn.
            if record.get("superseded"):
                return
            continue
        text = guard.visible_text(row) if record.get("root") and not row.get("error") else ""
        if not text or not row.get("uuid"):
            continue
        withheld = record.get("audience") == "withheld"
        reading = classify(text)
        if reading.held:
            continue  # Whose text it is cannot be told: never words; step() holds it.
        updates, rest = reading.updates, reading.narration
        if reading.replies:
            # The worker publishes a human steer's marked reply, but the
            # transcript does not say that it did: only Gateway does.
            replies = [[sid, row["uuid"], reply] for sid, reply in reading.replies
                       if sid in record.get("steers", ())]
            if replies:
                record["replies"] = replies
                return
            rest = ""  # An answer to another session.
        elif (row.get("message") or {}).get("stop_reason") == "end_turn":
            record["answered"] = "answer"  # Published as the turn's answer.
            if not withheld and record.get("notice") == "owed":
                record["notice"] = None  # Undecided, it may answer the session: the notice stays owed.
            return
        pieces = [[row["uuid"], rest]] if rest and not withheld else []
        pieces += [[source, update] for source, update in zip(update_sources(row["uuid"], len(updates)), updates)]
        if pieces:
            record["pieces"] = [[source, first, part] for first, whole in pieces
                                for parts in [split_reply(whole)]
                                for source, part in zip(part_sources(first, len(parts)), parts)]
            record.update(at=produced_at(row), done=0, seen=False, suppressed=False)
            return


def first_words_step(state, chat, thread, gateway, config, send=post, now=None):
    """Give the human the first words of each turn a paired human opened, or
    say once, as the system, that there are none yet.

    The worker records the opening (first-words-<turn>.json) before it types
    the original, only when the words go where the turn's answer goes; from
    then on only this forwarder writes it. It holds three facts: `answered`,
    `audience` (and the `pieces` or `replies` still to post) and `notice`
    ("owed", then "told"). Each part, and the notice, is done only with
    Gateway's receipt and is otherwise offered again under the same source,
    which Gateway deduplicates, so a restart on either side neither loses nor
    repeats it. A steer's marked reply is offered as that steer's reply: Gateway
    answers "same" once the worker handed it over, "running" while the worker
    still can, and otherwise publishes it by the same route. Pieces, replies and
    an owed notice never expire; the rest only once its turn is over and the
    whole transcript was read. Returns True when nothing is left,
    None while an opening waits for its words, False when Gateway did not take
    something."""
    now = time.time() if now is None else now
    result, openings = True, []
    try:
        running = (Path(state) / "turn-active").read_text().strip()
    except FileNotFoundError:
        running = None
    except OSError:
        return False  # Unknown is not "no turn": nothing is judged or retired.
    for path in Path(state).glob("first-words-*.json"):
        try:
            record = json.loads(path.read_text())
            openings.append((float(record["createdAt"]), path, record))
            uuid.UUID(record["turn"]), Path(record["transcript"]), int(record["offset"])
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            openings = [item for item in openings if item[1] != path]
    openings.sort(key=lambda item: item[0])

    def offer(source, text, *meta):
        return receipt(send(gateway, config, chat, thread, source, text, ",".join(meta)))

    for position, (created, path, record) in enumerate(openings):
        guard, before = _guard(), json.dumps(record)
        unheard = guard.opening_unheard(state, record["turn"])
        said = unheard.exists()
        if said and not record.get("notice") and not guard.opening_released(record):
            record["notice"] = "owed"
        exhausted = not opening_found(record) and find_first_words(state, record, running)
        if json.dumps(record) != before:
            save_opening(path, record)
        if said:
            unheard.unlink(missing_ok=True)
        while record.get("pieces"):
            source, first, part = record["pieces"][record["done"]]
            at = [f"at={record['at']}"] if record.get("at") is not None else []
            got = offer(source, part, *at, f"first={first}", "prompt=1")
            if got in (None, "none"):
                result = False
                break
            record["done"] += 1
            record["seen"] |= got in RETAINED
            record["suppressed"] |= got == "suppressed"
            if record["done"] == len(record["pieces"]):
                if record["seen"]:
                    record.update(answered="words", notice=None)
                elif record["suppressed"]:
                    record["notice"] = record.get("notice") or "owed"
                del record["pieces"]
            save_opening(path, record)
        got = None
        while record.get("replies"):
            refused = record.get("refused")
            if refused and now - refused[0] > REFUSED_REPLY_SECONDS > now - refused[1]:
                result = None if result is True else result
                break  # Gateway still cannot take it: ask once a minute.
            sid, source, reply = record["replies"][0]
            got = offer(source, reply, f"steer={sid}", f"session={Path(record['transcript']).stem}")
            if got in (None, "none", "running"):
                if got == "none":
                    record["refused"] = [refused[0] if refused else now, now]
                    save_opening(path, record)
                if got != "running":
                    result = False
                elif result is True:
                    result = None
                break
            record["heard"] = record.get("heard") or got in RETAINED
            del record["replies"][0]
            if not record["replies"] and record["heard"]:
                record.update(answered="reply", notice=None)
            save_opening(path, record)
        if record.get("notice") == "owed" and not record.get("pieces") and got != "running":
            source = str(uuid.uuid5(uuid.UUID(record["turn"]), "unheard"))
            if offer(source, UNHEARD_NOTICE, f"first={source}", "notice=1") in (None, "none"):
                result = False
            else:
                record["notice"] = "told"
                save_opening(path, record)
        if record.get("answered") in ("words", "reply") or (
                record.get("answered") and record.get("audience") != "withheld"):
            # The session has answered since: an earlier turn's notice is obsolete.
            for _, earlier_path, earlier in openings[:position]:
                if earlier.get("notice") == "owed":
                    earlier["notice"] = None
                    save_opening(earlier_path, earlier)
        if record.get("pieces") or record.get("replies") or record.get("notice") == "owed":
            continue
        over = record.get("answered") or record.get("superseded")
        if running != record["turn"] and (over or exhausted and now - created > OPENING_TTL_SECONDS):
            path.unlink(missing_ok=True)
        elif not over and result is True:
            result = None
    for unheard in Path(state).glob("first-words-*.unheard"):
        if not unheard.with_suffix(".json").exists():
            unheard.unlink(missing_ok=True)  # Its opening was settled and is gone.
    return result


def wait_posting_first_words(seconds, state, chat, thread, gateway, config, step=first_words_step,
                             clock=time.monotonic, sleep=time.sleep):
    """Sleep between two passes, but look for owed first words every 0.3 s: the
    model's first tool waits for their receipt. After a refusal, every 2 s."""
    until = clock() + seconds
    while True:
        try:
            left = step(state, chat, thread, gateway, config)
        except Exception:  # noqa: BLE001 - first words never stop forwarding
            left = False
        rest = until - clock()
        if rest <= 0:
            return
        sleep(min(rest, FIRST_RETRY_SECONDS if left is False else 0.3))


TURN_ROWS = "turn-rows"


MARKED_OPEN = re.compile(r"\[Gateway reply ([^\]\n]+)\]\n")
MARKER = re.compile(r"\[Gateway (?:end )?reply\b")
# Gateway's bound for one correction's reply (stopping.rs, console-output).
CORRECTION_REPLY_BYTES = 65536
UNRESOLVED = "unresolved-replies.jsonl"


Reading = collections.namedtuple("Reading", "replies held text updates narration")


def classify(text):
    """The one reading of the visible text of an assistant message, before
    anything of it is published (by step() or as first words).

    It reads the message's top-level blocks together, in order. A closed
    marked reply belongs to its correction, never to the topic: `replies`
    holds those Gateway can deliver as their correction's reply ((steer,
    reply): a UUID, a reply that is not empty and within Gateway's bound). A
    closed `[Gateway update]` block is for the topic, in either order with the
    replies. `held` stays unresolved: a reply block Gateway could never take
    (placeholder id, empty, oversize, a marker nested in it), and, when a
    marker stands anywhere else (indented, unclosed, nested in an update), all
    that is left for the topic, since whose text it is cannot be told. What is
    safe for the topic: `text` (the message without its reply blocks, empty
    when nothing visible remains), its `updates` and the `narration` around
    them."""
    replies, held, kept = [], [], []
    lines = text.strip().splitlines()
    index = 0
    while index < len(lines):
        if lines[index].strip() == UPDATE_OPEN:
            # A whole update is one top-level block: what it holds stays in it.
            end = next((at for at in range(index + 1, len(lines)) if lines[at].strip() == UPDATE_CLOSE), None)
            if end is not None:
                kept += lines[index:end + 1]
                index = end + 1
                continue
        opening = MARKED_OPEN.fullmatch(lines[index] + "\n")
        closing = opening and f"[Gateway end reply {opening.group(1)}]"
        end = next((at for at in range(index + 1, len(lines)) if lines[at].strip() == closing), None)
        if end is None:
            kept.append(lines[index])
            index += 1
            continue
        sid, reply = opening.group(1), "\n".join(lines[index + 1:end]).strip()
        try:
            valid = str(uuid.UUID(sid)) == sid.lower()
        except ValueError:
            valid = False
        if valid and reply and not MARKER.search(reply) and len(reply.encode()) <= CORRECTION_REPLY_BYTES:
            replies.append((sid, reply))
        else:
            held.append(reply or lines[index])
        index = end + 1
    text = re.sub(r"\n{3,}", "\n\n", "\n".join(kept)).strip()
    if MARKER.search(text):
        return Reading(replies, held + [text], "", [], "")
    updates, narration = update_blocks(text)
    visible = re.sub(r"<daimon-result>.*?</daimon-result>", "", text, flags=re.S).strip()
    return Reading(replies, held, text if visible else "", updates, narration)


def hold_unresolved(state, source, held):
    """Record once that pieces of a native message stay unresolved."""
    path = Path(state) / UNRESOLVED
    try:
        if any(json.loads(line).get("source") == source for line in path.read_text().splitlines()):
            return
    except (FileNotFoundError, ValueError):
        pass
    with path.open("a") as stream:
        stream.write(json.dumps({"source": source, "pieces": len(held)}) + "\n")


def forward_floor(state):
    try:
        return int((Path(state) / "forward-from").read_text())
    except (FileNotFoundError, ValueError):
        return 0


def turn_rows(state, path):
    """([(start, end)], start of the open one or None): this transcript's rows
    that closed Gateway turns took, and where the running turn began
    (console-worker.py record_turn_rows). Rows between two turns are in none."""
    try:
        turns = [(first, last) for name, first, last in json.loads((Path(state) / TURN_ROWS).read_text())
                 if name == path.name]
    except (FileNotFoundError, ValueError, TypeError):
        return [(0, forward_floor(state))], None  # Only a worker from before this file wrote here.
    return ([turn for turn in turns if turn[1] is not None],
            next((first for first, last in turns if last is None), None))


def step(state, chat, thread, gateway, config, pool_file, cursor, path, send=post):
    """One pass over new transcript rows. Returns True when nothing is left pending."""
    cursor_file = state / "forwarder-cursor"
    # Read the turn marker first: the worker writes its interim replies and
    # its rows before it removes turn-active, so a closed turn's rows and
    # verdicts are complete when this pass sees no turn.
    active = (state / "turn-active").exists()
    try:
        turns, current = turn_rows(state, path)
        interim = interim_replies(state)
    except OSError:
        return False  # Whose rows these are is not known now: none is passed over.
    size = path.stat().st_size
    # The cursor reads every row once for refusals; a turn's rows only skip
    # delivery of the reply that Gateway turn already collected.
    cursor["offset"] = min(cursor["offset"], size)
    with open(path, "rb") as stream:
        stream.seek(cursor["offset"])
        lines = list(complete_rows(stream, 8 * 1024 * 1024))
    if not lines:
        return cursor["pending"] is None
    rows = []
    for line in lines:
        try:
            rows.append(json.loads(line))
        except ValueError:
            rows.append(None)
    position = cursor["offset"]
    fresh = []
    for line, row in zip(lines, rows):
        if position >= cursor["scanned"] and row is not None:
            fresh.append(row)
        position += len(line)
    record_limits(pool_file, path, fresh)
    cursor["scanned"] = max(cursor["scanned"], cursor["offset"] + sum(map(len, lines)))
    position = cursor["offset"]
    for line, row in zip(lines, rows):
        start, position = position, position + len(line)
        owned = any(first <= start < last for first, last in turns)
        # Only the running turn's own rows wait for it.
        running = not owned and (active if current is None else start >= current)
        if typed_prompt(row):
            cursor["prompt"] = True
        text = reply_text(row)
        verdict = interim.get(row["uuid"]) if text is not None else None
        if isinstance(verdict, str):
            text = verdict  # The text after a marked reply the worker published, also when offered again.
        elif text is not None and cursor["pending"] != row["uuid"]:
            if verdict is False:
                text = None  # The worker already published it (a correction reply).
            elif verdict is None and running:
                # Possibly this turn's answer: wait until the worker supersedes
                # it or the turn closes.
                cursor.update(offset=start, pending=None, done=0)
                save_state(cursor_file, cursor)
                return True
            elif verdict is None and owned:
                text = None  # A closed turn's answer, delivered by the turn.
        notice = False
        if text is None and not owned and not running:
            # A goal continuation the human-waiting guard ended outside a Gateway turn.
            text = guard_notice(row)
            notice = text is not None
        updates = []
        if not notice:
            # One audience rule for the whole message, before anything goes out.
            body = text if text is not None else tool_use_text(row)
            reading = classify(body or "")
            replies, held = reading.replies, list(reading.held)
            # A finished reply goes whole; a message that calls a tool, only its updates.
            text, updates = (None, reading.updates) if text is None else (reading.text or None, [])
            for sid, answer in replies:
                # Only as its correction's reply, by Gateway's per-correction
                # delivery, deduplicated by the correction.
                got = receipt(send(gateway, config, chat, thread, row["uuid"], answer,
                                   f"steer={sid},session={path.stem}"))
                if got == "running":
                    # The turn's worker can still deliver it: look again later.
                    cursor.update(offset=start, pending=None, done=0)
                    save_state(cursor_file, cursor)
                    return True
                if got is None:  # Not known whether Gateway took it.
                    cursor.update(offset=start, pending=row["uuid"], done=0)
                    save_state(cursor_file, cursor)
                    return False
                if got == "none":
                    held.append(answer)  # Gateway cannot establish its owner.
            if held:
                hold_unresolved(state, row["uuid"], held)
        if updates:
            # Explicit progress updates inside or outside a turn: each block is
            # its own message, once (its source derives from the native message).
            parts, sources, firsts = [], [], []
            for update, source in zip(updates, update_sources(row["uuid"], len(updates))):
                pieces = split_reply(update)
                parts += pieces
                sources += part_sources(source, len(pieces))
                firsts += [source] * len(pieces)
        elif text:
            parts = split_reply(text)
            sources = part_sources(row["uuid"], len(parts))
            firsts = [sources[0]] * len(parts)
        if text or updates:
            done = cursor["done"] if cursor["pending"] == row["uuid"] else 0
            at = produced_at(row)

            def meta_of(index):
                return ",".join([*([f"at={at}"] if at is not None else []), f"first={firsts[index]}",
                                 *(["prompt=1"] if cursor.get("prompt") else []),
                                 *(["notice=1"] if notice else [])])
            for index in range(done, len(parts)):
                result = send(gateway, config, chat, thread, sources[index], parts[index], meta_of(index))
                accepted, reply = result if isinstance(result, tuple) else (result, {})
                if accepted and reply.get("loop_stop"):
                    handle_loop_stop(state, reply, chat, thread, gateway, config)
                if not accepted:
                    # Keep this reply and everything after it for the next pass.
                    cursor.update(offset=start, pending=row["uuid"], done=index)
                    save_state(cursor_file, cursor)
                    return False
            cursor["prompt"] = False
        cursor.update(offset=position, pending=None, done=0)
    save_state(cursor_file, cursor)
    return True


OWN_GOAL = "own-goal.json"
GUARD_PREFIX = "[human-waiting guard]"
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
GOAL_TYPE_RETRY_SECONDS = 20
GOAL_TYPE_ATTEMPTS = 3


def guard_notice(row):
    """A short topic line for a native goal continuation the guard ended."""
    if not (isinstance(row, dict) and row.get("type") == "system"
            and row.get("subtype") == "stop_hook_summary" and not row.get("isSidechain")
            and row.get("preventedContinuation") is True and row.get("uuid")):
        return None
    reason = row.get("stopReason")
    if not (isinstance(reason, str) and reason.startswith(GUARD_PREFIX)):
        return None
    return "Goal continuation held. " + reason[len(GUARD_PREFIX):].strip()


def load_console():
    """The console worker's own Console: one keystroke helper for every writer."""
    spec = importlib.util.spec_from_file_location("claude_console_worker", Path(__file__).with_name("console-worker.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def accepted(result):
    """post() answers a bool or (accepted, Gateway's reply)."""
    return bool(result[0] if isinstance(result, tuple) else result)


def own_goal_withdraw(gateway, config, chat, thread):
    """Ask Gateway to withdraw this topic's session goal sets not yet delivered
    to the console. True once Gateway answered."""
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "own-goal-withdraw", chat, thread],
                                capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return False
    return result.returncode == 0


def own_goal_allowed(gateway, config, chat, thread):
    """(allowed, reason): Gateway refuses while a Coordinated Stop holds the
    topic or for an arbiter topic. Unreachable means not allowed now."""
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "own-goal-allowed", chat, thread],
                                capture_output=True, timeout=30)
        reply = json.loads(result.stdout or b"{}") if result.returncode == 0 else {}
    except (OSError, subprocess.SubprocessError, ValueError):
        return False, None
    if not isinstance(reply, dict):
        return False, None
    return reply.get("allowed") is True, reply.get("reason")


REARM = "goal-rearm.json"
REARM_ATTEMPTS = 3
REARM_RETRY_SECONDS = 20
REARM_EXPIRY_SECONDS = 3600


def goal_rearm(gateway, config, chat, thread, request):
    """Gateway's reply to a native goal re-arm, or None when unreachable."""
    encoded = base64.b64encode(request["condition"].encode()).decode()
    expected = [request["goalId"], str(request["offset"])] if (
        isinstance(request.get("goalId"), str) and isinstance(request.get("offset"), int)) else []
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "goal-rearm", chat, thread, encoded,
                                 *expected],
                                capture_output=True, timeout=60)
        reply = json.loads(result.stdout or b"{}") if result.returncode == 0 else None
    except (OSError, subprocess.SubprocessError, ValueError):
        return None
    return reply if isinstance(reply, dict) else None


def rearm_step(state, chat, thread, gateway, config, console=None, call=goal_rearm, now=None):
    """A native goal whose next step needed a Gateway turn ended its
    continuation (the Stop hook asked for this re-arm): once the console is
    idle and no Gateway turn holds it, Gateway re-arms the same goal as a
    Gateway goal turn, so the goal continues with a controller instead of
    waiting for a human message."""
    state = Path(state)
    path = state / REARM
    try:
        request = json.loads(path.read_text())
    except (OSError, ValueError):
        return None
    now = time.time() if now is None else now
    if (not isinstance(request, dict) or not isinstance(request.get("condition"), str)
            or not request["condition"].strip()
            or now - int(request.get("at") or 0) > REARM_EXPIRY_SECONDS
            or int(request.get("attempts", 0)) >= REARM_ATTEMPTS):
        path.unlink(missing_ok=True)
        return None
    if (state / "turn-active").exists() or now - int(request.get("triedAt") or 0) < REARM_RETRY_SECONDS:
        return None
    console = console or load_console().Console(state.name)
    screen = console.screen()
    if not idle_with_empty_composer(screen):
        return None
    guard = _guard()
    if guard.rearm_superseded(state, transcript(state), request):
        remove_hold(path, request.get("operation"))
        return None
    reply = call(gateway, config, chat, thread, request)
    if reply is None:
        request.update(attempts=int(request.get("attempts", 0)) + 1, triedAt=int(now))
        save_hold(path, request.get("operation"), request)
        return None
    remove_hold(path, request.get("operation"))
    return reply


def idle_with_empty_composer(screen):
    """Claude is not working and its whole composer is on screen and empty."""
    return (bool(screen) and not any(marker in screen.lower() for marker in WORKING_MARKERS)
            and _guard().empty_composer(screen))


def goal_command(hold):
    if hold.get("action") in ("clear", "complete"):
        return "/goal clear"
    condition = hold.get("newCondition")
    if hold.get("action") == "set" and isinstance(condition, str) and condition.strip():
        return "/goal " + " ".join(part.strip() for part in condition.splitlines() if part.strip())
    return None


def rows_after(path, offset, limit=4 * 1024 * 1024):
    try:
        with open(path, "rb") as stream:
            stream.seek(offset)
            raw = stream.read(limit)
    except (OSError, TypeError):
        return []
    rows = []
    for line in raw.splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict):
            rows.append(row)
    return rows


def goal_applied(hold, rows):
    """Whether a native goal sentinel written after the typed command confirms it."""
    for row in rows:
        status = row.get("attachment")
        if (row.get("type") != "attachment" or row.get("isSidechain") or not isinstance(status, dict)
                or status.get("type") != "goal_status" or status.get("sentinel") is not True):
            continue
        if hold["action"] in ("clear", "complete") and status.get("met") is True:
            return True
        if hold["action"] == "set" and status.get("met") is False and not status.get("failed"):
            return True  # Claude may normalise the condition text; a new goal set after typing confirms.
    return False


def announce_text(hold, outcome=None):
    if outcome == "refused":
        return "Own goal change not applied: a Coordinated Stop or arbiter rule holds this topic."
    if outcome == "unconfirmed":
        return "Own goal change typed 3 times without native confirmation; continuations stay held."
    action = hold.get("action")
    return {"pause": "Paused its own goal; continuations are held.",
            "resume": "Resumed its own goal.",
            "clear": "Cleared its own goal.",
            "complete": "Marked its own goal complete and cleared it.",
            "set": f"Set its own goal: {hold.get('newCondition', '')}"[:PART_CHARS]}.get(action)


@functools.lru_cache(maxsize=1)
def _guard():
    spec = importlib.util.spec_from_file_location(
        "human_waiting_hook", Path(__file__).with_name("human-waiting-hook.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def hold_still_current(hold, transcript_path):
    """The hold still speaks for the console's goal: the native goal is the one
    the session held (none, for a set made without a goal) and nobody typed a
    prompt since (a human's newer /goal or message overrides the hold)."""
    guard = _guard()
    goal = guard.goal_state(transcript_path) if transcript_path else None
    if (goal["id"] if goal else None) != hold.get("goalId"):
        return False
    offset = hold.get("offset")
    return not (isinstance(offset, int) and guard.prompt_since(transcript_path, offset))


def save_hold(path, operation, hold):
    """Write the hold back only while it is still the one that was read."""
    try:
        current = json.loads(path.read_text())
    except (OSError, ValueError):
        return False
    if not isinstance(current, dict) or current.get("operation") != operation:
        return False
    temporary = path.with_name(f"{path.name}.fw{os.getpid()}.tmp")
    temporary.write_text(json.dumps(hold))
    os.replace(temporary, path)
    return True


def remove_hold(path, operation):
    try:
        current = json.loads(path.read_text())
        if isinstance(current, dict) and current.get("operation") == operation:
            path.unlink()
    except (OSError, ValueError):
        pass


def own_goal_step(state, transcript_path, chat, thread, gateway, config, send=post, console=None,
                  lock=None, allowed=own_goal_allowed, withdraw=own_goal_withdraw):
    """Announce the session's own goal change and apply clear or set natively.

    Typing happens only outside Gateway turns, after Gateway confirmed no
    Coordinated Stop holds the topic, with the writer lease free (never waited
    for) and, under that lease, no Gateway turn, Claude idle and its composer
    empty. At most GOAL_TYPE_ATTEMPTS attempts; only a native goal sentinel
    written after the keystroke confirms it. Gateway applies and announces a
    change that a Gateway turn took (via "gateway"); here it is only removed
    once confirmed."""
    state = Path(state)
    path = state / OWN_GOAL
    try:
        hold = json.loads(path.read_text())
    except (OSError, ValueError):
        return
    if not isinstance(hold, dict) or not isinstance(hold.get("operation"), str):
        return
    operation = hold["operation"]
    changed = False

    def announce(outcome=None):
        key = "announced" if outcome is None else f"announced-{outcome}"
        if hold.get(key):
            return True
        text = announce_text(hold, outcome)
        source = str(uuid.uuid5(uuid.NAMESPACE_URL, f"own-goal/{operation}/{outcome or 'change'}"))
        if text and accepted(send(gateway, config, chat, thread, source, text)):
            hold[key] = True
            return True
        return False

    local = hold.get("via") != "gateway"
    if (local and hold.get("action") in ("pause", "clear", "complete") and not hold.get("withdrawn")
            and withdraw(gateway, config, chat, thread)):
        # A goal set still queued in Gateway must not start the goal again.
        hold["withdrawn"] = changed = True
    if local and not hold.get("announced") and hold.get("action") in ("pause", "resume"):
        changed |= announce()
    if hold.get("action") == "resume" and (hold.get("announced") or not local):
        remove_hold(path, operation)
        return
    command = goal_command(hold)
    if command and isinstance(hold.get("typedOffset"), int) and transcript_path:
        if goal_applied(hold, rows_after(transcript_path, hold["typedOffset"])):
            if local:
                announce()
            remove_hold(path, operation)
            return
    attempts = int(hold.get("attempts", 0))
    due = not hold.get("typedAt") or time.time() - hold["typedAt"] >= GOAL_TYPE_RETRY_SECONDS
    if local and command and due and not hold.get("refused") and attempts >= GOAL_TYPE_ATTEMPTS:
        changed |= announce("unconfirmed")
    elif local and command and due and not hold.get("refused") and not (state / "turn-active").exists():
        console = console or load_console().Console(state.name)
        if idle_with_empty_composer(console.screen()):
            ok, _reason = allowed(gateway, config, chat, thread)
            if not ok and _reason is not None:
                hold["refused"] = True
                announce("refused")
                if hold.get("action") == "set":
                    remove_hold(path, operation)  # Nothing started; clear and complete keep holding.
                    return
                changed = True
            elif ok:
                with (lock or writer_lease)(state) as held:
                    # Check again under the lease: a Gateway turn or a person may
                    # have taken the console meanwhile, or set a newer goal.
                    if held and not hold_still_current(hold, transcript_path):
                        remove_hold(path, operation)
                        return
                    if (held and not (state / "turn-active").exists()
                            and idle_with_empty_composer(console.screen())):
                        size = Path(transcript_path).stat().st_size if transcript_path and Path(transcript_path).exists() else 0
                        console.command(command)
                        hold.update(typedAt=int(time.time()), typedOffset=size, attempts=attempts + 1)
                        changed = True
    if changed:
        save_hold(path, operation, hold)


class writer_lease:
    """The console's writer lease, taken only when free (never waited for)."""

    def __init__(self, state):
        self.path = Path(state) / "writer.lock"
        self.fd = None

    def __enter__(self):
        import fcntl
        try:
            self.fd = os.open(self.path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
            fcntl.flock(self.fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except OSError:
            return False

    def __exit__(self, *exc):
        if self.fd is not None:
            os.close(self.fd)
        return False


def main(state, chat, thread, gateway, config, pool_file=None):
    cursor_file = state / "forwarder-cursor"
    path = transcript(state)
    cursor = load_state(cursor_file, path)
    current = path
    delay = FIRST_RETRY_SECONDS
    while True:
        wait_posting_first_words(delay, state, chat, thread, gateway, config)
        path = transcript(state)
        if path != current:
            current, cursor = path, load_state(cursor_file, path)
        if not path or not path.exists():
            continue
        delivered = step(state, chat, thread, gateway, config, pool_file, cursor, path)
        try:
            own_goal_step(state, path, chat, thread, gateway, config)
        except Exception:  # noqa: BLE001 - the own-goal step never stops forwarding
            pass
        try:
            rearm_step(state, chat, thread, gateway, config)
        except Exception:  # noqa: BLE001 - the re-arm step never stops forwarding
            pass
        delay = FIRST_RETRY_SECONDS if delivered else min(delay * 2, MAX_RETRY_SECONDS)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:6], *(sys.argv[6:7] or [None]))
