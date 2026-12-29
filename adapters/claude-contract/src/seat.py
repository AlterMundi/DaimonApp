"""Takes a seat of the Claude account pool for one native session (#1628).

The adapter runs this text as `python3 -B -c TEXT BROKER POOL` with one JSON
request on standard input. BROKER is the old engine's own
`adapters/claude/account-pool.py`: its rules, its pool file, its
`rotation.sqlite3` and its one immediate transaction serve both engines. This
only puts its steps in order for a session of the new core. The answer names a
slot, its directory and an opaque name of its account, never the account.
"""
import importlib.util
import json
import stat
import sys
import time


def load(path):
    spec = importlib.util.spec_from_file_location("account_pool", path)
    broker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(broker)
    return broker


def exclude(broker, pool, *, account, until):
    """What an earlier release of the adapter kept: only until when. False when
    the pool has no such account, and the adapter keeps the limit."""
    email = broker.account_email(pool, account)
    if email is None:
        return False
    now = int(time.time())
    with broker.Transaction(pool) as db:
        broker.exclude(db, pool, email, "unknown", until, now, now, f"{account}:{until}")
    return True


def record(broker, pool, readings):
    """Gives the broker what the provider said, as it came, and names what it
    took. One that is not taken: the pool has no such account and the account
    is out, so the adapter keeps it."""
    told = broker.observe_all(pool, readings) if readings else []
    return [kept["id"] for kept, r in zip(readings, told) if r["recorded"] or r["until"] is None]


def meaning(broker, kept):
    """Until when a reading keeps its account out, by the broker's rule alone:
    for while the pool cannot record it."""
    said = broker.provider_reading(kept["reading"], kept["at"])
    return max((end for end in (said["plan"], said["paid"]) if end is not None), default=None)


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
        chosen, offer = broker.keep_seat(pool, native, offer["from"]), None
    elif offer and not idle:
        return {"cut": "headroom" if early else "quota", "from": offer["from"].get("slot"),
                "to": offer["to"]["slot"]}
    elif early:
        moved = broker.hand_off(pool, **session, origin=offer["from"]["email"], target=offer["to"]["email"],
                                reason="headroom")
        chosen = broker.keep_seat(pool, native, offer["from"]) if "reason" in moved else moved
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
    return {"slot": chosen["slot"], "account": broker.account_id(account["email"]), "directory": chosen["configurationDirectory"],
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
    request = json.load(sys.stdin)
    readings = request["readings"]
    answer = {"until": {kept["id"]: meaning(broker, kept) for kept in readings}, "recorded": [], "recordedOut": []}
    try:
        pool = broker.load_pool(sys.argv[2])
        # What the provider said of a seat counts for both engines, before any choice.
        answer["recordedOut"] += [out for out in request["out"] if exclude(broker, pool, **out)]
        answer["recorded"] += record(broker, pool, readings)
        taken = take(broker, pool, **request["take"]) if request["take"] else {}
        answer.update(taken, windows=windows(broker, pool, taken))
    except Exception as error:  # noqa: BLE001
        # Only its kind: a message could hold what the pool keeps private.
        print(f"account pool: {type(error).__name__}", file=sys.stderr)
        answer["refused"] = "the account pool does not answer"
    print(json.dumps(answer))


try:
    main()
except Exception as error:  # noqa: BLE001
    sys.exit(f"account pool: {type(error).__name__}")
