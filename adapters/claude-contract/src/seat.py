"""Takes a seat of the Claude account pool for one native session (#1628).

The adapter runs this text as `python3 -B -c TEXT BROKER POOL` with one JSON
request on standard input. BROKER is the old engine's own
`adapters/claude/account-pool.py`: its rules, its pool file, its
`rotation.sqlite3` and its one immediate transaction serve both engines. This
only puts its steps in order for a session of the new core. The answer names a
slot and its directory, never an account.
"""
import importlib.util
import json
import sys
import time


def load(path):
    spec = importlib.util.spec_from_file_location("account_pool", path)
    broker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(broker)
    return broker


def exclude(broker, pool, *, slot, directory, until):
    """Keeps both engines off a seat until then. It is the broker's own limit,
    which each release of it reads; its functions take one only for a window of
    the plan or for the seat a session is pinned to now. A seat keeps its slot
    where its directory moves. False when the pool has no such seat: nobody can
    run on it, and the adapter keeps the limit."""
    account = next((a for a in pool["accounts"] if a["slot"] == slot), None) or broker.slot_for_directory(pool, directory)
    if account is None:
        return False
    with broker.Transaction(pool) as db:
        db.execute("""INSERT INTO limits VALUES(?,?) ON CONFLICT(email)
                      DO UPDATE SET resets=MAX(limits.resets, excluded.resets)""", (account["email"], until))
    return True


def account(count):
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


def take(broker, pool, *, native, home, workspace, started, idle, human):
    """The session's own seat while it has quota, or else the one it moved to."""
    def history(account):
        return broker.transcript_paths(account["configurationDirectory"], workspace, native)[1]

    broker.named(pool)
    held = [a for a in pool["accounts"] if a["configurationDirectory"] and history(a).is_file()]
    if started and not held:
        return {"refused": "claude_session_history_missing"}
    # A session from before the pool has no pin: its seat is the one that
    # holds its history.
    original = max(held, key=lambda a: history(a).stat().st_size, default=None)
    session = {"home": home, "workspace": workspace, "native": native}
    chosen = broker.select_account(
        pool, **session, resumed=bool(held), sdk=True, humanOriginal=human,
        original=original and {**original, "binary": pool["binary"]},
        allowHandoff=True, allowProactive=False)
    offer = chosen.get("handoff")
    if offer and not idle:
        # Its own work keeps it on a seat that is out. The broker counts for
        # how long, and alerts past its bound (#1666).
        account(lambda: broker.move_blocked(pool, native, "session_not_idle"))
    elif offer:
        transfer = broker.begin_transfer(
            pool, native=native, decision=offer["decision"], origin=offer["from"]["slot"], target=offer["to"]["slot"])
        chosen = {"reason": "claude_pool_decision_changed"} if transfer is None else broker.hand_off(
            pool, **session, origin=offer["from"]["email"], target=offer["to"]["email"],
            decision=offer["decision"], transfer=transfer)
    if "reason" in chosen:
        # Work in the background keeps the session where it is, and may end
        # long before the seat's reset: no time is given then.
        resets = (chosen.get("decision") or {}).get("resetsAt") or chosen.get("resetsAt")
        return {"refused": chosen["reason"], "resetsAt": resets if idle else None}
    account(lambda: unblock(broker, pool, native))
    path = history(chosen)
    return {"slot": chosen["slot"], "directory": chosen["configurationDirectory"],
            "transcript": str(path) if path.is_file() else None}


def main():
    broker = load(sys.argv[1])
    pool = broker.load_pool(sys.argv[2])
    request = json.load(sys.stdin)
    # What the provider said of a seat counts for both engines, before any choice.
    if request["windows"]:
        broker.record_usage(pool, None, request["windows"], directory=request["directory"])
    recorded = [out["slot"] for out in request["out"] if exclude(broker, pool, **out)]
    taken = take(broker, pool, **request["take"]) if request["take"] else {}
    print(json.dumps({**taken, "recorded": recorded}))


try:
    main()
except Exception as error:  # noqa: BLE001
    # Only its kind: a message could hold what the pool keeps private.
    sys.exit(f"account pool: {type(error).__name__}")
