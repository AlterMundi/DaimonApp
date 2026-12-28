"""Takes a seat of the Claude account pool for one native session (#1628).

The adapter runs this text as `python3 -B -c TEXT BROKER POOL` with one JSON
request on standard input. BROKER is the old engine's own
`adapters/claude/account-pool.py`: its rules, its pool file, its
`rotation.sqlite3` and its one immediate transaction serve both engines. This
only puts its steps in order for a session of the new core. The answer names a
slot, its directory and an opaque name of its account, never the account.
"""
import hashlib
import importlib.util
import json
import stat
import sys
import time
from pathlib import Path


def load(path):
    spec = importlib.util.spec_from_file_location("account_pool", path)
    broker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(broker)
    return broker


def opaque(account):
    """The pool knows an account by its address alone: a slot without a name
    changes with the order of the list, and a directory can move."""
    return hashlib.sha256(account["email"].encode()).hexdigest()


def exclude(broker, pool, *, account, until):
    """Keeps both engines off an account until then. It is the broker's own
    limit, which each release of it reads; its functions take one only for a
    window of the plan or for the seat a session is pinned to now. False when
    the pool has no such account: nobody can run on it, and the adapter keeps
    the limit."""
    email = next((a["email"] for a in pool["accounts"] if opaque(a) == account), None)
    if email is None:
        return False
    with broker.Transaction(pool) as db:
        db.execute("""INSERT INTO limits VALUES(?,?) ON CONFLICT(email)
                      DO UPDATE SET resets=MAX(limits.resets, excluded.resets)""", (email, until))
    return True


def set_aside(broker, pool, *, native, history, home):
    """The session begins again where `history` is, which is kept under another
    name and holds nothing but refused prompts: the copies of it that other
    seats have from when it moved go. The broker would take them for another
    history, and refuse to move the session there. One that is not the
    beginning of it, byte for byte, is left."""
    history = Path(history)
    for account in pool["accounts"]:
        projects = broker.config_root(account["configurationDirectory"], home) / "projects"
        for copy in projects.glob(f"*/{native}.jsonl"):
            if copy.is_file() and not copy.samefile(history) and (
                    broker.digest(copy) == broker.digest(history, copy.stat().st_size)):
                copy.unlink()


def tell(count):
    """The broker's alerts never change which seat a session gets."""
    try:
        count()
    except Exception as error:  # noqa: BLE001
        print(f"account pool alert: {type(error).__name__}", file=sys.stderr)


def unblock(broker, pool, native):
    """The session has a seat: no move of it waits any more. The old engine
    does this with the scope of a completed turn, which this one has not."""
    with broker.Transaction(pool) as db:
        broker.clear_move_block(db, native, "served", int(time.time()))


def stay(broker, pool, native, current):
    """The session keeps the seat it is on, which has quota: an early move
    waits for the next turn boundary, or did not commit."""
    with broker.Transaction(pool) as db:
        broker.touch(db, native, current["email"], int(time.time()))
    return current


def take(broker, pool, *, native, home, workspace, started, idle, human, busy=False):
    """The session's own seat while it has quota, or else the one it moved to.

    `idle`: Claude runs nothing that its end would cut. `busy`: Claude has
    subagents or commands in the background, or is inside a native turn of
    its own. An early move waits while Claude is busy: its seat still has
    quota, so nothing is cut for it. A move that is due while Claude is not
    idle is otherwise answered with `cut` and the seats: the adapter ends
    Claude, records what ran, and asks again (#1794). That is a seat that is
    out, whose work cannot go on anyway, or an early move at the end of a
    native turn (its Stop hook), which cuts nothing."""
    def history(account):
        return broker.transcript_paths(account["configurationDirectory"], workspace, native)[1]

    def size(account):
        """None: no history there, or `remove-copies` took that copy meanwhile."""
        try:
            info = history(account).stat()
        except (FileNotFoundError, NotADirectoryError):
            return None
        return info.st_size if stat.S_ISREG(info.st_mode) else None

    broker.named(pool)
    sizes = [(size(a), a) for a in pool["accounts"] if a["configurationDirectory"]]
    held = [(there, a) for there, a in sizes if there is not None]
    if started and not held:
        return {"refused": "claude_session_history_missing"}
    # A session from before the pool has no pin: its seat is the one that
    # holds its history.
    original = max(held, key=lambda of: of[0], default=(0, None))[1]
    session = {"home": home, "workspace": workspace, "native": native}
    # Early moves (the pool's `proactiveMoves`): past the broker's threshold
    # (80 % used, more with a fast burn) toward a seat with 15 points more
    # headroom. The broker keeps every rule of it.
    chosen = broker.select_account(
        pool, **session, resumed=bool(held), sdk=True, humanOriginal=human,
        original=original and {**original, "binary": pool["binary"]},
        allowHandoff=True, allowProactive=True)
    offer = chosen.get("handoff")
    early = bool(offer) and offer.get("reason") == "headroom"
    if offer and not idle and early and busy:
        chosen, offer = stay(broker, pool, native, offer["from"]), None
    elif offer and not idle:
        return {"cut": "headroom" if early else "quota", "from": offer["from"].get("slot"),
                "to": offer["to"]["slot"]}
    elif early:
        moved = broker.hand_off(pool, **session, origin=offer["from"]["email"], target=offer["to"]["email"],
                                reason="headroom")
        chosen = stay(broker, pool, native, offer["from"]) if "reason" in moved else moved
    elif offer:
        transfer = broker.begin_transfer(
            pool, native=native, decision=offer["decision"], origin=offer["from"]["slot"], target=offer["to"]["slot"])
        chosen = {"reason": "claude_pool_decision_changed"} if transfer is None else broker.hand_off(
            pool, **session, origin=offer["from"]["email"], target=offer["to"]["email"],
            decision=offer["decision"], transfer=transfer)
    if "reason" in chosen:
        resets = (chosen.get("decision") or {}).get("resetsAt") or chosen.get("resetsAt")
        return {"refused": chosen["reason"], "resetsAt": resets}
    tell(lambda: unblock(broker, pool, native))
    path = history(chosen)
    account = next(a for a in pool["accounts"] if a["slot"] == chosen["slot"])
    return {"slot": chosen["slot"], "account": opaque(account), "directory": chosen["configurationDirectory"],
            "transcript": str(path) if path.is_file() else None}


def windows(broker, pool, answer):
    """What the provider last said of the seat's windows, for a person to read:
    nothing of it changes which seat a session gets."""
    try:
        return broker.config_status(pool, answer["directory"]).get("windows", {}) if "directory" in answer else {}
    except Exception as error:  # noqa: BLE001
        print(f"account pool usage: {type(error).__name__}", file=sys.stderr)
        return {}


def main():
    broker = load(sys.argv[1])
    pool = broker.load_pool(sys.argv[2])
    request = json.load(sys.stdin)
    if "aside" in request:
        return set_aside(broker, pool, **request["aside"])
    # What the provider said of a seat counts for both engines, before any choice.
    if request["windows"]:
        broker.record_usage(pool, None, request["windows"], directory=request["directory"])
    recorded = [out["account"] for out in request["out"] if exclude(broker, pool, **out)]
    taken = take(broker, pool, **request["take"]) if request["take"] else {}
    print(json.dumps({**taken, "windows": windows(broker, pool, taken), "recorded": recorded}))


try:
    main()
except Exception as error:  # noqa: BLE001
    # Only its kind: a message could hold what the pool keeps private.
    sys.exit(f"account pool: {type(error).__name__}")
