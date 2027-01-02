# The Claude pool

Conversations on Claude run through the core's adapter
([`adapters/claude-contract`](../claude-contract)). This directory has what
pays for them, on the one host that holds the seats:

- `account-pool.py`: the broker. It chooses the seat of each session, moves a
  session when its seat is out, and says how each seat is
  ([docs/claude-credential-pool.md](../../docs/claude-credential-pool.md)).
- `seat-proxy.py`: the same pool for a body on another machine, which then holds
  no login.
- `seat-route.py`: on such a body, its own login for when the pool's host cannot
  be reached.
- `pool-call.py`: one request to a model with no session, for programs of the
  owner.
- `identity-first/`: the operational appendix that follows a standing identity
  ([docs/core-rewrite-entry.md](../../docs/core-rewrite-entry.md#the-base-context-and-identity-first)).
