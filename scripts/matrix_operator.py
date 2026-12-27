#!/usr/bin/env python3
"""Owner-selected Matrix transport and reads; private binding, bounded JSON stdin.

No runtime is loaded outside its daemon, approval is signed, model is invoked
or uncertain native send retried. --receive reads one selected-thread page;
--inbox reads one selected channel page. Neither installs attention or reserves
model work. --native-owner is a separate, explicitly configured account-owner
pipe session over the existing signed work/journal; it never starts a model or
selects funding values. The controller owns execution and its resource contract.
--we-origin submits one retained original to a configured same-being recipient.
--we-read and --we-return address one selected original in a same-being thread.
--members reads this host's adopted signed tribe membership; it never sends.
"""

import argparse
import json
import math
import os
import re
import sys
import time
from dataclasses import dataclass, replace
from pathlib import Path

from matrix_execution import (
    MAX_TEXT_BYTES,
    MatrixConversationReceipt,
    MatrixConversationTransport,
    MatrixExecutionError,
    canonical,
    closed,
    destination,
    identifier,
    strict_json,
    text,
)

MESSAGING_METHODS = frozenset(
    {"messaging.send", "messaging.delivery", "messaging.reply", "messaging.inbox"}
)
WE_SEND_METHODS = frozenset({"we.converse"})
WE_OBSERVATION_METHODS = frozenset({"runtime.status", "we.conversation.page"})
WE_RETURN_TTL_MS = 30_000
MEMBERS_SCHEMA = "daimon-gateway.matrix-members/v1"
# 128 members at the longest signed address (317 characters) plus their
# being references stay below the 64 KiB host reply bound; the serialized
# answer is checked against it as well.
MAX_MEMBERS = 128
# Below the Gateway's 65,536-byte host reply bound, leaving room for framing.
MAX_MEMBERS_ANSWER_BYTES = 65000
MAX_MEMBERSHIP_RECORDS = 4096


def host_timeout():
    """Use the existing owner's remaining command budget after SDK startup."""
    value = os.environ.get("DAIMON_MATRIX_HOST_DEADLINE_MS")
    if value is None:
        return 10  # Compatible standalone invocation without an App deadline.
    if (not re.fullmatch(r"[1-9][0-9]{0,15}", value)):
        raise MatrixExecutionError("Invalid owner host deadline")
    remaining = (int(value) - time.time_ns() // 1_000_000) / 1000
    if not 0.05 <= remaining <= 60:
        raise MatrixExecutionError("Owner host deadline expired or unavailable")
    return remaining


@dataclass(frozen=True)
class NativeOwnerClient:
    """Separate existing purpose capabilities for one authenticated runtime."""

    messaging: object
    observation: object
    timeout_seconds: float = 10
    deadline_ns: int | None = None
    conversation_methods: frozenset[str] = MESSAGING_METHODS
    observation_methods: frozenset[str] = frozenset({"runtime.status"})

    def __post_init__(self):
        if (
            self.messaging.config.expected_server
            != self.observation.config.expected_server
            or self.messaging.config.runtime_id != self.observation.config.runtime_id
            or self.messaging.socket_path != self.observation.socket_path
        ):
            raise MatrixExecutionError(
                "Select one authenticated runtime for both purposes"
            )

    @property
    def config(self):
        return self.messaging.config

    def invoke(self, method, params):
        if method in self.observation_methods:
            client = self.observation
        elif method in self.conversation_methods:
            client = self.messaging
        else:
            raise MatrixExecutionError("Unsupported technical host operation")
        return replace(
            client, timeout_seconds=self.timeout_seconds, deadline_ns=self.deadline_ns
        ).invoke(method, params)


@dataclass(frozen=True)
class EnrolledOwnerClient:
    """Existing signed messaging enrollment plus authenticated native responses."""

    messaging: object
    verified_source: dict
    timeout_seconds: float = 10
    deadline_ns: int | None = None
    intake_after: int = 0

    @property
    def config(self):
        return self.messaging.config

    def invoke(self, method, params):
        if method not in {"messaging.send", "messaging.reply", "messaging.inbox", "messaging.delivery"}:
            raise MatrixExecutionError("Unsupported technical host operation")
        return replace(self.messaging, timeout_seconds=self.timeout_seconds,
                       deadline_ns=self.deadline_ns).invoke(method, params)


def verified_enrollment(client, source, enrollment):
    """Verify public enrollment; never load a runtime, custody or private ledger."""
    from daimon_matrix.canonical import unb64url
    from daimon_matrix.messaging_config import protected_read, verify_public_binding

    value = closed(enrollment, ("application", "binding", "identity", "public_key"))
    for field in ("application", "binding"):
        if not isinstance(value[field], str) or not Path(value[field]).is_absolute():
            raise MatrixExecutionError("Owner-local absolute enrollment reference required")
    identity = value["identity"]
    if (not isinstance(identity, dict)
            or identity.get("runtime_id") != client.config.runtime_id
            or identity.get("runtime_label") != client.config.runtime_label
            or identity.get("origin") != dict(client.config.expected_server)
            or {"being_ref": identity.get("being_ref"),
                "embodiment_id": identity.get("origin", {}).get("embodiment_id")} != source):
        raise MatrixExecutionError("Signed enrollment differs from selected owner")
    application = strict_json(protected_read(value["application"]))
    binding = strict_json(protected_read(value["binding"]))
    verify_public_binding(identity, unb64url(value["public_key"], length=32), application, binding)
    if application.get("client", {}).get("descriptor") != client.config.capability.descriptor:
        raise MatrixExecutionError("Signed enrollment differs from active messaging client")
    return dict(source)


def configured_client(path, source, *, required_methods=("messaging.send",),
                      same_being=False, body_status_only=False):
    from daimon_matrix.messaging_config import protected_read

    raw = strict_json(protected_read(path))
    we_schema = "daimon-gateway.matrix-we-binding/v1"
    if same_being or (body_status_only and isinstance(raw, dict) and raw.get("schema") == we_schema):
        binding = closed(raw, ("schema", "conversation", "observation", "source"))
        if binding["schema"] != we_schema or binding["source"] != source:
            raise MatrixExecutionError("Explicit same-being owner binding required")
        conversation = load_sdk_reference(binding["conversation"])
        observation = load_sdk_reference(binding["observation"])
        if (
            not WE_SEND_METHODS <= set(conversation.config.capability.methods)
            or not WE_OBSERVATION_METHODS <= set(observation.config.capability.methods)
            or conversation.config.capability.capability_id == observation.config.capability.capability_id
        ):
            raise MatrixExecutionError("Separate same-being send and observation grants required")
        return NativeOwnerClient(
            conversation, observation, conversation_methods=WE_SEND_METHODS,
            observation_methods=WE_OBSERVATION_METHODS,
        )
    enrolled = raw.get("schema") == "telecodex.matrix-host-binding/v2" if isinstance(raw, dict) else False
    names = ("schema", "messaging", "enrollment" if enrolled else "observation", "source")
    if enrolled and "intake_after" in raw:
        names += ("intake_after",)
    binding = closed(raw, names)
    intake_after = binding.get("intake_after", 0)
    if type(intake_after) is not int or not 0 <= intake_after <= 2**53 - 1:
        raise MatrixExecutionError("Bounded owner-selected initial inbox frontier required")
    if binding["schema"] not in {"telecodex.matrix-host-binding/v1", "telecodex.matrix-host-binding/v2"}:
        raise MatrixExecutionError("Explicit owner Matrix host binding required")
    if binding["source"] != source:
        raise MatrixExecutionError("Owner binding differs from selected source")

    messaging = load_sdk_reference(binding["messaging"])
    methods = set(messaging.config.capability.methods)
    if not set(required_methods) <= methods <= MESSAGING_METHODS:
        raise MatrixExecutionError("Existing messaging-only capability required")
    if enrolled:
        return EnrolledOwnerClient(messaging, verified_enrollment(messaging, source, binding["enrollment"]),
                                   intake_after=intake_after)
    observation = load_sdk_reference(binding["observation"])
    if "runtime.status" not in observation.config.capability.methods:
        raise MatrixExecutionError("Existing source observation capability required")
    return NativeOwnerClient(messaging, observation)


def load_sdk_reference(value):
    from daimon_matrix.client import ClientConfig, LocalClient
    from daimon_matrix.messaging_config import protected_read

    closed(value, ("socket", "client_config", "client_key"))
    for item in value.values():
        if not isinstance(item, str) or not Path(item).is_absolute():
            raise MatrixExecutionError("Owner-local absolute SDK reference required")
    config = ClientConfig.load(
        Path(value["client_config"]),
        protected_read(Path(value["client_key"]), size=32),
    )
    return LocalClient(Path(value["socket"]), config)


def body_status(value, client, *, timeout=10):
    """Expose only identity metadata from an authenticated runtime observation."""
    source = closed(value["source"], ("being_ref", "embodiment_id"))
    selected = replace(client, timeout_seconds=timeout)
    _, observed = selected.invoke("runtime.status", {})
    runtime = observed.get("result", {}) if observed.get("ok") is True else {}
    origin = runtime.get("local_origin", {})
    if (
        runtime.get("schema") != "dm.runtime.status/v1"
        or runtime.get("integrity") != "ok"
        or runtime.get("being_ref") != source["being_ref"]
        or origin.get("embodiment_id") != source["embodiment_id"]
        or not isinstance(origin.get("incarnation_id"), str)
        or not isinstance(runtime.get("manifest_hash"), str)
    ):
        raise MatrixExecutionError("Authenticated body observation differs from selection")
    return {
        "schema": runtime["schema"],
        "integrity": runtime["integrity"],
        "being_ref": runtime["being_ref"],
        "manifest_hash": runtime["manifest_hash"],
        "local_origin": {
            "embodiment_id": origin["embodiment_id"],
            "incarnation_id": origin["incarnation_id"],
        },
    }


def verified_members(records, *, steward, tribe_ref, pinned=()):
    """Active members of one tribe from adopted records (specs/tribe-membership.md).

    The owning verifier decides every rule: the records are replayed through
    `daimon_matrix.tribe_membership.MembershipRegistry` exactly as its
    constructor reloads its own store on restart (`_verify(at_adoption=False)`,
    then the host's pinned policies), but with no database, so nothing is
    written. Upstream follow-up: a public read-only reader in the SDK would
    replace this use of the registry's restart path. Any refused record
    refuses the whole answer. A member's signed home mailbox address is the
    only label returned.
    """
    from daimon_matrix.tribe_membership import MembershipError, MembershipRegistry

    if not isinstance(records, list) or len(records) > MAX_MEMBERSHIP_RECORDS:
        raise MatrixExecutionError("Bounded adopted membership required")
    try:
        registry = MembershipRegistry(None, steward=steward)
        for index, record in enumerate(records):
            try:
                registry._remember(record, *registry._verify(record, at_adoption=False))
            except MembershipError as error:
                raise MatrixExecutionError(
                    f"Adopted membership record {index} refused: {error.code}"
                ) from error
        registry.pin(list(pinned))
    except MembershipError as error:
        raise MatrixExecutionError(f"Adopted membership refused: {error.code}") from error
    if registry.policy(tribe_ref) is None:
        raise MatrixExecutionError("Adopted tribe admission policy unavailable")
    # Adoption refuses these; a store that holds them anyway is not trusted.
    orphans = sorted(set(registry._removals) - set(registry._admissions))
    if orphans:
        raise MatrixExecutionError(f"Adopted removal of admission {orphans[0]} has no admission")
    active = {}
    for row in registry.members(tribe_ref):
        if row["being_ref"] in active:
            raise MatrixExecutionError(
                f"Duplicate active admission {row['admission_id']} for {row['being_ref']}"
            )
        active[row["being_ref"]] = row["home"]
    if len(active) > MAX_MEMBERS:
        raise MatrixExecutionError(f"Adopted membership exceeds {MAX_MEMBERS} members")
    answer = {
        "schema": MEMBERS_SCHEMA,
        "tribe_ref": tribe_ref,
        "members": [{"being_ref": being, "home": home} for being, home in sorted(active.items())],
    }
    if len(json.dumps(answer, separators=(",", ":")).encode()) > MAX_MEMBERS_ANSWER_BYTES:
        raise MatrixExecutionError("Adopted membership answer exceeds the host reply bound")
    return answer


def adopted_members(value, binding_path):
    """This host's adopted tribe membership, read-only, from its current application.

    The owner binding names the receiving application root. Its signed
    publication selects the current application, which pins the tribe and the
    steward key; the mailbox's membership store holds the adopted records.
    Nothing is written, sent or cached.
    """
    import sqlite3
    from contextlib import closing
    from urllib.parse import quote

    from daimon_matrix.messaging_config import config_digest, protected_read, read_document

    source = closed(value["source"], ("being_ref", "embodiment_id"))
    binding = strict_json(protected_read(binding_path))
    messaging = binding.get("messaging") if isinstance(binding, dict) else None
    if not isinstance(messaging, dict) or binding.get("source") != source:
        raise MatrixExecutionError("Owner binding differs from selected source")
    client_config = messaging.get("client_config")
    if not isinstance(client_config, str) or not Path(client_config).is_absolute():
        raise MatrixExecutionError("Owner-local absolute SDK reference required")
    root = Path(client_config).parent
    publication = read_document(root / "publication.json")
    body = publication.get("body") if isinstance(publication, dict) else None
    generation = body.get("generation") if isinstance(body, dict) else None
    if not isinstance(generation, str) or not (
        generation == "." or re.fullmatch(r"generation-[0-9a-f]{32}", generation)
    ):
        raise MatrixExecutionError("Adopted tribe membership unavailable on this host")
    application = read_document((root if generation == "." else root / generation) / "application.json")
    store = application.get("membership", {}).get("store") if isinstance(application, dict) else None
    if (
        config_digest(application) != body.get("application_sha256")
        or application.get("schema") != "dm.messaging.application/v4"
        or not isinstance(store, str)
        or Path(store).name != store
        or store.startswith(".")
    ):
        raise MatrixExecutionError("Adopted tribe membership unavailable on this host")
    uri = "file:" + quote(str(root / store)) + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True, timeout=5)) as connection:
        rows = connection.execute(
            "SELECT raw FROM membership_record ORDER BY seq LIMIT ?",
            (MAX_MEMBERSHIP_RECORDS + 1,),
        ).fetchall()
    return verified_members(
        [json.loads(raw) for (raw,) in rows],
        steward=application["membership"]["steward"],
        tribe_ref=application["tribe"]["tribe_ref"],
        pinned=application["membership"].get("policies") or [],
    )


def we_original(original, local_body, client):
    """Resolve one selected event and this body's semantic intake receipt."""
    closed(original, ("author", "cursor", "event_id", "thread_id"))
    author = text(original["author"], 128)
    if author == local_body:
        raise MatrixExecutionError("Select an original from another embodiment")
    event_id = identifier(original["event_id"])
    thread_id = identifier(original["thread_id"])
    cursor = original["cursor"]
    if cursor is not None:
        text(cursor, 2048)
    message = None
    receipt = None
    # A fresh demo thread starts from an owner-selected cursor. Only the
    # selected thread is read, with no durable frontier advancement.
    for _ in range(16):
        _, response = client.invoke(
            "we.conversation.page", {"cursor": cursor, "limit": 4, "thread_id": thread_id}
        )
        page = response.get("result", {}) if response.get("ok") is True else {}
        if page.get("schema") != "dm.we.conversation-page/v2":
            raise MatrixExecutionError("Same-being conversation unavailable")
        for entry in page["entries"]:
            if entry["thread_id"] != thread_id:
                raise MatrixExecutionError("Same-being conversation differs from selection")
            if (entry["event_id"] == event_id and entry["kind"] == "message"
                    and entry["author"] == author and local_body in entry["addressees"]):
                message = text(entry["text"])
            if (entry["kind"] == "receipt" and entry["author"] == local_body
                    and entry["message_id"] == event_id and entry["outcome"] == "delivered"):
                receipt = identifier(entry["event_id"])
        if message is not None and receipt is not None:
            return {
                "event_id": event_id,
                "author": author,
                "thread_id": thread_id,
                "receipt_event_id": receipt,
                "text": message,
            }
        if not page["more"]:
            break
        next_cursor = text(page["cursor"], 2048)
        if next_cursor == cursor:
            break
        cursor = next_cursor
    raise MatrixExecutionError("Selected same-being original and intake receipt unavailable")


def we_conversation(value, client, *, timeout, respond=False):
    """One explicitly selected read or one submit of a retained return intent."""
    client = replace(client, timeout_seconds=timeout,
                     deadline_ns=time.monotonic_ns() + int(timeout * 1_000_000_000))
    observed = body_status(value, client, timeout=timeout)
    if observed != value["body"]:
        raise MatrixExecutionError("Authenticated body generation differs from selection")
    original = we_original(value["original"], observed["local_origin"]["embodiment_id"], client)
    if not respond:
        return {"schema": "daimon-gateway.matrix-we-original/v1", **original}

    return we_submit(
        client, request_id=value["send_id"], thread_id=original["thread_id"],
        recipient=original["author"], content=value["text"],
        schema="daimon-gateway.matrix-we-return/v1",
    )


def we_origin(value, client, *, timeout, recipient):
    """Submit an already retained human original to the owner's fixed destination."""
    closed(value, ("source", "body", "request_id", "thread_id", "text"))
    client = replace(client, timeout_seconds=timeout,
                     deadline_ns=time.monotonic_ns() + int(timeout * 1_000_000_000))
    observed = body_status(value, client, timeout=timeout)
    if observed != value["body"] or recipient == observed["local_origin"]["embodiment_id"]:
        raise MatrixExecutionError("Authenticated original author differs from selection")
    destination({"kind": "body", "being_ref": observed["being_ref"],
                 "embodiment_id": recipient})
    return we_submit(
        client, request_id=value["request_id"], thread_id=value["thread_id"],
        recipient=recipient, content=value["text"], schema="daimon-gateway.matrix-we-origin/v1",
    )


def we_baseline(value, client, *, timeout):
    """Pin the current observation frontier without inspecting prior messages."""
    closed(value, ("source", "thread_id"))
    client = replace(client, timeout_seconds=timeout,
                     deadline_ns=time.monotonic_ns() + int(timeout * 1_000_000_000))
    body = body_status(value, client, timeout=timeout)
    _, response = client.invoke("we.conversation.page", {
        "cursor": "tail", "limit": 1, "thread_id": identifier(value["thread_id"]),
    })
    page = response.get("result", {}) if response.get("ok") is True else {}
    if (page.get("schema") != "dm.we.conversation-page/v2"
            or page.get("entries") != [] or page.get("more") is not False):
        raise MatrixExecutionError("Authenticated Matrix observation frontier unavailable")
    return {"body": body, "cursor": text(page.get("cursor"), 2048)}


def we_submit(client, *, request_id, thread_id, recipient, content, schema):
    request_id = identifier(request_id)
    params = {
        "request_id": request_id,
        "thread_id": identifier(thread_id),
        "addressees": [recipient],
        "text": text(content),
        "ttl_ms": WE_RETURN_TTL_MS,
    }
    outcome = {
        "schema": schema,
        "request_id": request_id,
        "state": "undetermined",
    }
    from daimon_matrix.client import ClientError

    # Reserve a bounded read against the same request if the send response
    # is lost. The read cannot author an event or re-drive the carrier.
    sending = client
    if client.deadline_ns is not None:
        reserve = min(2.0, client.timeout_seconds / 4)
        sending = replace(client, deadline_ns=client.deadline_ns - int(reserve * 1_000_000_000))
    try:
        _, response = sending.invoke("we.converse", params)
    except (ClientError, OSError):
        response = {}
    result = response.get("result", {}) if response.get("ok") is True else {}
    if (
        result.get("schema") == "dm.we.converse-result/v1"
        and result.get("thread_id") == params["thread_id"]
        and result.get("addressees") == params["addressees"]
        and isinstance(result.get("message_hash"), str)
        and re.fullmatch(r"[0-9a-f]{64}", result["message_hash"])
        and isinstance(result.get("deliveries"), list)
    ):
        outcome.update(
            message_id=identifier(result["message_id"]),
            message_hash=result["message_hash"],
            thread_id=result["thread_id"],
        )
        for delivery in result["deliveries"]:
            if delivery["embodiment_id"] == recipient and delivery["state"] == "delivered":
                outcome.update(
                    state="delivered", receipt_event_id=identifier(delivery["receipt_event_id"])
                )
                return outcome
    selection = {"request_id": request_id, "thread_id": params["thread_id"], "recipient_id": recipient}
    try:
        _, response = client.invoke("we.conversation.page", {"retained_delivery": selection})
    except (ClientError, OSError):
        return outcome
    result = response.get("result", {}) if response.get("ok") is True else {}
    if (
        result.get("schema") == "dm.we.retained-delivery/v1"
        and result.get("state") == "delivered"
        and all(result.get(key) == value for key, value in selection.items())
        and isinstance(result.get("message_hash"), str)
        and re.fullmatch(r"[0-9a-f]{64}", result["message_hash"])
        and outcome.get("message_id", result.get("message_id")) == result.get("message_id")
        and outcome.get("message_hash", result["message_hash"]) == result["message_hash"]
    ):
        outcome.update(
            state="delivered",
            thread_id=selection["thread_id"],
            message_id=identifier(result["message_id"]),
            message_hash=result["message_hash"],
            receipt_event_id=identifier(result["receipt_event_id"]),
        )
    return outcome


def send(value, client, *, timeout=10, coordination=None):
    """Trusted controller snapshot plus already authenticated client; no runner."""
    closed(value, ("status", "source"))
    transport = MatrixConversationTransport(
        value["status"], value["source"], client, coordination=coordination
    )
    native = transport.send(timeout=timeout)
    request = value["status"]["request"]
    # The SDK authenticates the resolved destination (including its authority
    # metadata). The controller retains only its selected social recipient plus
    # native correlation IDs; signed wire evidence remains in the SDK journal.
    submission = {
        key: native[key]
        for key in ("send_id", "message_id", "message_hash", "thread_id", "author")
    }
    submission["destination"] = request["destination"]
    return {
        "schema": "telecodex.matrix-transport-outcome/v1",
        "request": request["id"],
        "binding": request["binding"],
        "submission": submission,
    }


def receive(value, client, *, timeout=10):
    """Explicit owner inspection only; callbacks are retained by the caller."""
    closed(value, ("status", "source", "after", "limit"))
    if value["source"] != value["status"].get("claimed_source"):
        raise MatrixExecutionError("Selected reader differs from retained source")
    return MatrixConversationReceipt(value["status"], client).read_replies(
        after=value["after"],
        limit=value["limit"],
        timeout=timeout,
    )


def inbox(value, client, *, timeout=10, intake_window=True):
    """One selected authenticated channel page; never send, poll or run a model.

    The native SDK verifies signatures and current audience. This projection
    preserves source identities; it is not an independent signature verifier,
    human original, receiving execution approval or evidence of a response.
    """
    closed(value, ("source", "channel_id", "after", "limit"))
    source = closed(value["source"], ("being_ref", "embodiment_id"))
    destination({"kind": "body", **source})
    after, limit, channel = value["after"], value["limit"], value["channel_id"]
    if (
        type(after) is not int
        or not 0 <= after <= 2**53 - 1
        or type(limit) is not int
        or not 1 <= limit <= 3
        or not isinstance(channel, str)
        or not 1 <= len(channel) <= 128
        or type(timeout) not in (int, float)
        or not math.isfinite(timeout)
        or not 0.05 <= timeout <= 60
        or client.config.expected_server.get("embodiment_id") != source["embodiment_id"]
    ):
        raise MatrixExecutionError("Bounded owner-selected inbox page required")
    deadline = time.monotonic_ns() + int(timeout * 1_000_000_000)
    if client.deadline_ns is not None:
        deadline = min(deadline, client.deadline_ns)
    selected = replace(client, timeout_seconds=timeout, deadline_ns=deadline)
    if isinstance(selected, EnrolledOwnerClient):
        if selected.verified_source != source:
            raise MatrixExecutionError("Authenticated inbox owner changed")
    else:
        _, observed = selected.invoke("runtime.status", {})
        runtime = observed.get("result", {}) if observed.get("ok") is True else {}
        if (
            runtime.get("schema") != "dm.runtime.status/v1"
            or runtime.get("being_ref") != source["being_ref"]
            or runtime.get("local_origin", {}).get("embodiment_id") != source["embodiment_id"]
        ):
            raise MatrixExecutionError("Authenticated inbox owner changed")
    native_after = after
    if isinstance(selected, EnrolledOwnerClient) and intake_window:
        if after == 0:
            native_after = selected.intake_after
        elif after < selected.intake_after:
            raise MatrixExecutionError("Initial inbox window cannot rebase an existing cursor")
    _, response = selected.invoke(
        "messaging.inbox",
        {
            "channel_id": channel,
            "after": native_after,
            "limit": limit,
        },
    )
    page = response.get("result", {}) if response.get("ok") is True else {}
    if (
        page.get("channel_id") != channel
        or not isinstance(page.get("items"), list)
        or len(page["items"]) > limit
    ):
        raise MatrixExecutionError("Authenticated selected inbox page required")
    cursor, items = after, []
    for row in page["items"]:
        sequence, message = row["inbox_sequence"], row["message"]
        if type(sequence) is not int or not max(cursor, native_after) < sequence <= 2**53 - 1:
            raise MatrixExecutionError("Inbox cursor is not monotonic")
        author = {
            "being_ref": message["being_ref"],
            "embodiment_id": message["origin"]["embodiment_id"],
        }
        destination({"kind": "body", **author})
        digest = message["content_hash"]
        if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise MatrixExecutionError("Immutable native message digest required")
        body = message["payload"]["body"]
        raw = body.get("text")
        available = (
            isinstance(raw, str)
            and bool(raw.strip())
            and len(raw.encode()) <= MAX_TEXT_BYTES
        )
        items.append(
            {
                "inbox_sequence": sequence,
                "message_id": identifier(message["event_id"]),
                "message_hash": digest,
                "author": author,
                "thread_id": identifier(message["payload"]["intent"]["thread_id"]),
                "destination": body.get("destination"),
                "response_context": body.get("response_context"),
                "coordination": body.get("coordination"),
                "text": raw if available else None,
                "state": "available" if available else "unsupported_payload",
            }
        )
        # Only the authenticated mailbox view carries the signed sender address;
        # Gateway distributes those rows as mail (one job per original).
        if isinstance(message.get("from"), str) and re.fullmatch(
            r"[a-z0-9][a-z0-9-]{0,62}@[a-z0-9][a-z0-9.-]{0,252}", message["from"]
        ):
            items[-1]["mailbox"] = True
        cursor = sequence
    result = {
        "schema": "daimon.matrix-inbox-page/v1",
        "source": source,
        "channel_id": channel,
        "after": after,
        "next_cursor": cursor,
        "items": items,
        "page_full": len(page["items"]) == limit,
        "meaning": "SDK-authenticated peer source, never human speech or execution authority",
    }
    if native_after != after:
        result["meaning"] = ("SDK-authenticated owner-selected intake after native frontier "
                             + str(native_after) + "; after/next_cursor are consumer cursors. "
                             "Earlier originals remain in native history; no review is claimed.")
    if len(canonical(result).encode()) > 65536:
        raise MatrixExecutionError(
            "Bounded inbox projection required; cursor not advanced"
        )
    return result


def respond(value, client, *, timeout=10, inspect_only=False):
    """Execute/inspect one already retained response intent, never make a new one.

    The application must persist its intent before invoking this adapter. Native
    Matrix retains the send identity, verifies the parent and determines the
    group/direct audience. A failed/ambiguous result is never retried here.
    """
    closed(
        value,
        ("source", "channel_id", "parent", "send_id", "text", "effect_not_after_ms"),
    )
    parent = value["parent"]
    if not isinstance(parent, dict):
        raise MatrixExecutionError("Retained native parent required")
    sequence = parent.get("inbox_sequence")
    identifier(parent.get("message_id"))
    identifier(parent.get("thread_id"))
    identifier(value["send_id"])
    closed(value["source"], ("being_ref", "embodiment_id"))
    destination({"kind": "body", **value["source"]})
    if (
        type(sequence) is not int
        or not 1 <= sequence <= 2**53 - 1
        or type(value["effect_not_after_ms"]) is not int
        or value["effect_not_after_ms"] <= 0
        or not isinstance(value["text"], str)
        or not value["text"].strip()
        or len(value["text"].encode()) > MAX_TEXT_BYTES
        or type(timeout) not in (int, float)
        or not math.isfinite(timeout)
        or not 0.05 <= timeout <= 60
    ):
        raise MatrixExecutionError("Bounded retained response intent required")
    # Reuse the same owner/signature/audience reader and absolute deadline. A
    # group parent is valid: do not apply the directed-only private-relay helper.
    deadline = time.monotonic_ns() + int(timeout * 1_000_000_000)
    selected = replace(client, timeout_seconds=timeout, deadline_ns=deadline)
    if not inspect_only:
        page = inbox(
            {
                "source": value["source"],
                "channel_id": value["channel_id"],
                "after": sequence - 1,
                "limit": 1,
            },
            selected,
            timeout=timeout, intake_window=False,
        )
        if page["items"] != [parent]:
            raise MatrixExecutionError(
                "Selected native original differs from retained parent",
                reason="parent_differs",
            )
        method = "messaging.reply"
        params = {
            "channel_id": value["channel_id"],
            "received_channel_id": value["channel_id"],
            "message_id": parent["message_id"],
            "send_id": value["send_id"],
            "text": value["text"],
            "effect_not_after_ms": value["effect_not_after_ms"],
        }
    else:
        # Inspection cannot author or replay, including after the authoring
        # deadline. Still bind the observation to the actual current body.
        if isinstance(selected, EnrolledOwnerClient):
            if selected.verified_source != value["source"]:
                raise MatrixExecutionError("Authenticated response owner changed")
        else:
            _, observed = selected.invoke("runtime.status", {})
            status = observed.get("result", {}) if observed.get("ok") is True else {}
            if (status.get("being_ref") != value["source"]["being_ref"]
                    or status.get("local_origin", {}).get("embodiment_id") != value["source"]["embodiment_id"]):
                raise MatrixExecutionError("Authenticated response owner changed")
        method = "messaging.delivery"
        params = {"channel_id": value["channel_id"], "send_id": value["send_id"]}
    _, response = selected.invoke(method, params)
    if response.get("ok") is not True:
        error = response.get("error")
        code = error.get("code") if isinstance(error, dict) else None
        raise MatrixExecutionError(
            "Native response refused",
            reason=code if reason_code(code) else "native_refused",
        )
    result = response.get("result")
    if isinstance(result, dict) and "schema" not in result and "recipients" in result:
        direct = direct_parent(value)
        mailbox_report(
            result,
            value["send_id"],
            direct_author=parent["author"]["being_ref"] if direct else None,
        )
        return response_outcome(
            value, result, audience_complete=(not inspect_only) or direct
        )
    if not isinstance(result, dict):
        result = {}
    expected_parent = {
        "message_id": parent["message_id"],
        "message_hash": parent["message_hash"],
        "sender_being_ref": parent["author"]["being_ref"],
        "sender_embodiment_id": parent["author"]["embodiment_id"],
    }
    if (
        result.get("schema")
        not in ("dm.tribe.delivery/v1", "dm.tribe.direct-delivery/v1")
        or result.get("send_id") != value["send_id"]
        or result.get("author") != value["source"]
        or result.get("thread_id") != parent["thread_id"]
        or result.get("response_context") != expected_parent
    ):
        raise MatrixExecutionError(
            "Native response differs from retained intent",
            reason="response_differs_from_intent",
        )
    identifier(result.get("message_id"))
    if not isinstance(result.get("message_hash"), str) or not re.fullmatch(
        r"[0-9a-f]{64}", result["message_hash"]
    ):
        raise MatrixExecutionError("Immutable response digest required")
    original_destination = parent.get("destination")
    if original_destination is None:
        if result.get("destination") is not None:
            raise MatrixExecutionError(
                "A group reply cannot silently narrow its audience"
            )
    else:
        kind = original_destination.get("kind")
        expected = {"kind": kind, "being_ref": parent["author"]["being_ref"]}
        if kind == "body":
            expected["embodiment_id"] = parent["author"]["embodiment_id"]
        destination(expected)
        if not isinstance(result.get("destination"), dict) or any(
            result["destination"].get(k) != v for k, v in expected.items()
        ):
            raise MatrixExecutionError(
                "A direct reply must preserve its native recipient kind"
            )
    return response_outcome(value, result)


MAILBOX_STATES = frozenset({"enviado", "entregado", "fallo"})


def reason_code(value):
    return isinstance(value, str) and re.fullmatch(r"[a-z][a-z0-9_]{0,63}", value) is not None


def direct_parent(value):
    parent = value.get("parent")
    source = value.get("source")
    if not isinstance(parent, dict) or not isinstance(source, dict):
        return False
    dest = parent.get("destination")
    author = parent.get("author")
    return (
        isinstance(dest, dict)
        and dest.get("kind") in ("being", "body")
        and dest.get("being_ref") == source.get("being_ref")
        and isinstance(author, dict)
        and isinstance(author.get("being_ref"), str)
        and author.get("being_ref") != source.get("being_ref")
    )


def mailbox_report(result, send_id, *, direct_author=None):
    """Check the group mailbox's own delivery report of one retained send.

    A mailbox channel answers `messaging.reply` and `messaging.delivery` with
    `MailboxChannel.inspect`: {send_id, state, recipients, echo}, one leg per
    recipient mailbox from its outbox (`enviado` committed locally,
    `entregado` the recipient mailbox's signed receipt, `fallo` a terminal
    refusal) plus `legacy_*` legs for peers still on the replaced channel. The
    mailbox already verified the parent and kept its audience; this binds the
    report to the retained send identity. A report naming no leg is not a
    receipt: the outcome stays unknown and nothing is sent again.
    """
    invalid = MatrixExecutionError(
        "Mailbox delivery report differs from retained intent",
        reason="mailbox_report_invalid",
    )
    legs = result.get("recipients")
    if (
        set(result) != {"send_id", "state", "recipients", "echo"}
        or result["send_id"] != send_id
        or result["state"] not in MAILBOX_STATES
        or not isinstance(legs, list)
        or len(legs) > 256
        or not (result["echo"] is None or isinstance(result["echo"], dict))
    ):
        raise invalid
    if not legs:
        raise MatrixExecutionError(
            "No retained mailbox delivery for this send",
            reason="mailbox_delivery_unknown",
        )
    mailbox_states = set()
    seen = set()
    for leg in legs:
        if not isinstance(leg, dict) or not (
            isinstance(leg.get("recipient"), str) and 0 < len(leg["recipient"]) <= 320
        ):
            raise invalid
        if leg["recipient"] in seen:
            raise invalid
        seen.add(leg["recipient"])
        if set(leg) == {"recipient", "state", "retrying", "last_error"}:
            if (
                leg["state"] not in MAILBOX_STATES
                or type(leg["retrying"]) is not bool
                or (leg["state"] != "enviado" and leg["retrying"])
                or not (leg["last_error"] is None
                        or isinstance(leg["last_error"], str) and 0 < len(leg["last_error"]) <= 128)
            ):
                raise invalid
            mailbox_states.add(leg["state"])
        elif set(leg) == {"recipient", "state"}:
            if not (isinstance(leg["state"], str)
                    and re.fullmatch(r"legacy_[a-z_]{1,32}", leg["state"])):
                raise invalid
        else:
            raise invalid
    if direct_author is not None and (
        len(legs) != 1
        or ("retrying" not in legs[0] and legs[0]["recipient"] != direct_author)
    ):
        raise invalid
    # The mailbox's overall state is derived from its own legs only.
    overall = (
        "entregado" if mailbox_states == {"entregado"}
        else "fallo" if mailbox_states == {"fallo"}
        else "enviado"
    )
    if result["state"] != overall:
        raise invalid


def response_outcome(value, result, *, audience_complete=None):
    output = {
        "schema": "daimon.matrix-response-outcome/v1",
        "send_id": value["send_id"],
        "parent_message_id": value["parent"]["message_id"],
        "delivery": result,
        "meaning": "Native authored/receipt evidence, not model incorporation, task completion or human hearing",
    }
    if audience_complete is not None:
        output["audience_complete"] = bool(audience_complete)
    if len(canonical(output).encode()) > 65536:
        raise MatrixExecutionError(
            "Bounded response receipt required; inspect retained native outcome",
            reason="response_receipt_unbounded",
        )
    return output


def usage_receipt_command(selection, *, clock=time.time, monotonic=time.monotonic):
    """One owner-selected, bounded accounting program; no keys or price defaults.

    The one-shot program inherits this owned host's process group. It must not
    daemonize; the existing App owner kills that group on cancellation/expiry.
    Only its existing configured public verifier can authorize settlement.
    """
    import selectors
    import subprocess

    closed(selection, ("command", "timeout_seconds"))
    command = selection["command"]
    timeout = selection["timeout_seconds"]
    if (not isinstance(command, list) or not 1 <= len(command) <= 32
            or not all(isinstance(arg, str) and 0 < len(arg.encode()) <= 4096
                       and "\x00" not in arg for arg in command)
            or not Path(command[0]).is_absolute()
            or type(timeout) is not int or not 1 <= timeout <= 60):
        raise MatrixExecutionError("Owner-selected bounded accounting command required")
    command = tuple(command)

    def request_receipt(request):
        remaining = min(timeout, request["deadline_unix_ms"] / 1000 - clock())
        if remaining <= 0:
            return None  # Observation remains durable; do not renew its horizon.
        deadline = monotonic() + remaining
        raw = (canonical(request) + "\n").encode()
        if len(raw) > 65536:
            raise MatrixExecutionError("Accounting request exceeds bound")
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, close_fds=True, env={},
        )
        output = bytearray()
        sent = 0
        try:
            with selectors.DefaultSelector() as selector:
                os.set_blocking(process.stdin.fileno(), False)
                os.set_blocking(process.stdout.fileno(), False)
                selector.register(process.stdin, selectors.EVENT_WRITE, "write")
                selector.register(process.stdout, selectors.EVENT_READ, "read")
                while selector.get_map():
                    left = deadline - monotonic()
                    if left <= 0:
                        raise MatrixExecutionError("Accounting receipt unconfirmed at deadline")
                    for key, _ in selector.select(left):
                        if key.data == "write":
                            sent += os.write(key.fd, raw[sent:sent + 4096])
                            if sent == len(raw):
                                selector.unregister(key.fileobj)
                                process.stdin.close()
                        else:
                            chunk = os.read(key.fd, min(4096, 65537 - len(output)))
                            if not chunk:
                                selector.unregister(key.fileobj)
                                process.stdout.close()
                            else:
                                output.extend(chunk)
                                if len(output) > 65536:
                                    raise MatrixExecutionError("Accounting receipt exceeds bound")
            left = deadline - monotonic()
            if left <= 0 or process.wait(timeout=left) != 0:
                raise MatrixExecutionError("Accounting receipt unavailable")
            result = strict_json(bytes(output))
            return None if result is None else closed(result, ("usage", "proof"))
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise MatrixExecutionError("Accounting receipt unconfirmed; retain exposure") from exc
        finally:
            if process.poll() is None:
                process.kill()
            try:
                process.wait(timeout=1)
            except subprocess.TimeoutExpired as exc:
                raise MatrixExecutionError("Accounting process cleanup unconfirmed") from exc
            process.stdin.close()
            process.stdout.close()

    return request_receipt


def native_owner_session(value, client, selection_path, *, clock=time.time, monotonic=time.monotonic):
    """Run the selected private account binding in this existing host process."""
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    from daimon_matrix.execution_instruction import ApprovalVerifier, digest
    from daimon_matrix.execution_store import ExecutionStore
    from daimon_matrix.messaging_config import protected_read
    from daimon_matrix.review_runner import ProviderCostBound
    from matrix_execution import prepare_native_account_owner, serve_native_account_owner

    closed(value, ("source", "channel_id", "message_id", "inbox_sequence", "thread_id", "parent_allowance", "provider", "model", "message_hash", "local_execution_id"))
    selection = strict_json(protected_read(selection_path))
    required = ("schema", "store", "trust", "usage_trust", "instruction_id", "revision",
                "task", "cost_bound", "cost_proof", "registration")
    receipt_provider = None
    if isinstance(selection, dict) and selection.get("schema") == "telecodex.native-funding-binding/v2":
        closed(selection, (*required, "usage_receipt"))
        receipt_provider = usage_receipt_command(selection["usage_receipt"], clock=clock, monotonic=monotonic)
    else:
        closed(selection, required)
        if selection["schema"] != "telecodex.native-funding-binding/v1":
            raise MatrixExecutionError("Selected native funding binding required")
    for name in ("store", "trust", "usage_trust"):
        if not isinstance(selection[name], str) or not Path(selection[name]).is_absolute():
            raise MatrixExecutionError("Owner-selected absolute accounting reference required")

    def trust(path):
        keys = strict_json(protected_read(Path(path)))
        return ApprovalVerifier({principal: Ed25519PublicKey.from_public_bytes(bytes.fromhex(key))
                                 for principal, key in keys.items()})

    approval = trust(selection["trust"])
    store = ExecutionStore(Path(selection["store"]), approval, clock=clock,
                           usage_verifier=trust(selection["usage_trust"]))
    instruction = store.get_instruction(selection["instruction_id"], selection["revision"])
    bound = ProviderCostBound.verify(selection["cost_bound"], selection["cost_proof"], approval)
    if value["model"] != instruction.model or value["provider"] != instruction.provider:
        raise MatrixExecutionError("Native model selection differs from the signed cost binding")
    identifier(value["message_id"])
    if (not isinstance(value["message_hash"], str)
            or len(value["message_hash"]) != 64
            or any(c not in "0123456789abcdef" for c in value["message_hash"])
            or type(value["local_execution_id"]) is not int
            or value["local_execution_id"] < 1):
        raise MatrixExecutionError("Retained native source hash and execution required")
    closed(value["source"], ("being_ref", "embodiment_id"))
    if (value["source"] != {"being_ref": instruction.being, "embodiment_id": instruction.embodiment}
            or value["channel_id"] not in {scope.channel for scope in instruction.scope}
            or type(value["inbox_sequence"]) is not int or value["inbox_sequence"] < 1):
        raise MatrixExecutionError("Selected current original binding required")
    parent = closed(value["parent_allowance"], ("maxProviderAttempts", "maxRequestBytes", "deadlineUnixMs"))
    if (not all(type(item) is int and item > 0 for item in parent.values())
            or not 0 < parent["deadlineUnixMs"] - int(clock() * 1000) <= 600000):
        raise MatrixExecutionError("Original bounded native horizon required")
    deadline = time.monotonic_ns() + int((parent["deadlineUnixMs"] / 1000 - clock()) * 1e9)

    def read(message_id):
        if message_id != value["message_id"]:
            raise MatrixExecutionError("Only the selected original may be read")
        remaining = min(client.timeout_seconds, (deadline - time.monotonic_ns()) / 1e9)
        if remaining < 0.05:
            raise MatrixExecutionError("Native source deadline expired")
        current = replace(client, timeout_seconds=remaining, deadline_ns=deadline)
        # Reuse current owner qualification and SDK authentication; preserve the
        # raw signed event for the existing queue's immutable-source digest.
        if isinstance(current, EnrolledOwnerClient):
            if current.verified_source != value["source"]:
                raise MatrixExecutionError("Native source owner changed")
        else:
            _, observed = current.invoke("runtime.status", {})
            runtime = observed.get("result", {}) if observed.get("ok") is True else {}
            if (runtime.get("being_ref") != instruction.being
                    or runtime.get("local_origin", {}).get("embodiment_id") != instruction.embodiment):
                raise MatrixExecutionError("Native source owner changed")
        _, response = current.invoke("messaging.inbox", dict(
            channel_id=value["channel_id"], after=value["inbox_sequence"] - 1, limit=1))
        page = response.get("result", {}) if response.get("ok") is True else {}
        rows = page.get("items")
        if (page.get("channel_id") != value["channel_id"] or not isinstance(rows, list)
                or len(rows) != 1 or rows[0].get("inbox_sequence") != value["inbox_sequence"]
                or rows[0].get("message", {}).get("event_id") != message_id
                or rows[0].get("message", {}).get("content_hash") != value["message_hash"]):
            raise MatrixExecutionError("Current authenticated original unavailable")
        return rows[0]["message"]

    if digest(dict(selection["registration"])) != bound.registration_sha256:
        raise MatrixExecutionError("Native source policy differs from signed registration")
    mode = selection["registration"].get("source_mode", "coordination")
    host_source = None
    work_id = None
    if mode == "app_owned_inbox":
        host_source = {key: value[key] for key in (
            "channel_id", "message_id", "message_hash", "local_execution_id")}
    elif mode == "coordination":
        work_id = store.enqueue_coordination(value["message_id"], read)
        if work_id is None:
            raise MatrixExecutionError("Original is not eligible for the selected funded work")
    else:
        raise MatrixExecutionError("Unsupported signed native source policy")
    owner = prepare_native_account_owner(
        store, instruction, selection["task"], thread_id=value["thread_id"],
        parent_allowance=parent, cost_bound=bound, registration=selection["registration"],
        work_id=work_id, read_message=read, host_source=host_source, monotonic=monotonic,
    )
    serve_native_account_owner(owner, sys.stdin.fileno(), sys.stdout.fileno(),
                               receipt_provider=receipt_provider)


def read_native_owner_start():
    # Startup is bounded independently; the selected parent's original absolute
    # deadline then covers SDK reads and every session frame. Never read to EOF.
    import selectors
    deadline = time.monotonic() + host_timeout()
    raw = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(sys.stdin.fileno(), selectors.EVENT_READ)
        while b"\n" not in raw:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not selector.select(remaining):
                raise MatrixExecutionError("Native owner startup deadline expired")
            chunk = os.read(sys.stdin.fileno(), min(4096, 65537 - len(raw)))
            if not chunk:
                raise MatrixExecutionError("Native owner startup pipe closed")
            raw.extend(chunk)
            if len(raw) > 65536:
                raise MatrixExecutionError("Native owner startup exceeds bound")
    if raw[-1:] != b"\n" or raw.count(b"\n") != 1:
        raise MatrixExecutionError("One sequential native owner start required")
    return strict_json(raw)


def receiving_command(
    connection,
    binding,
    *,
    receive_only=False,
    inbox_only=False,
    respond_only=False,
    response_status_only=False,
    native_owner_only=False,
    body_status_only=False,
    we_read_only=False,
    we_return_only=False,
    we_baseline_only=False,
    we_origin_recipient=None,
    funding_binding=None,
    members_only=False,
):
    """Bootstrap this host module in the existing receiving owner's SDK context.

    This is owner configuration, never request/model JSON. Read the current
    native connection each invocation so an SDK successor cannot leave a cached
    host interpreter/import selection. Do not execute a connection's code string.
    """
    modes = (receive_only, inbox_only, respond_only, response_status_only,
             native_owner_only, body_status_only, we_read_only, we_return_only, we_baseline_only,
             we_origin_recipient is not None, members_only)
    if sum(modes) > 1:
        raise MatrixExecutionError("Select one host mode")
    with connection.open("rb") as stream:
        raw = stream.read(65537)
    if len(raw) > 65536:
        raise MatrixExecutionError("Bounded receiving connection required")
    value = strict_json(raw)
    command = value.get("command") if isinstance(value, dict) else None
    if (
        not isinstance(command, list)
        or len(command) != 16
        or any(
            not isinstance(item, str) or not item or len(item) > 8192
            for item in command
        )
        or command[1:5] != ["-B", "-I", "-S", "-c"]
        or command[9] != "clusterctl.onboarding_owner_client"
        or command[10] != "--code-digest"
        or command[12] != "--code-owner"
        or command[14] != "--binding"
        or len(command[11]) != 64
        or any(c not in "0123456789abcdef" for c in command[11])
        or not command[13].isdigit()
        or any(
            not Path(item).is_absolute() or ".." in Path(item).parts
            for item in (command[0], *command[6:9])
        )
    ):
        raise MatrixExecutionError("Supported receiving owner context required")
    if native_owner_only and funding_binding is None:
        raise MatrixExecutionError("Native owner requires private funding binding")
    script = str(Path(__file__).resolve())
    bootstrap = (
        "import os,sys,runpy\n"
        "venv,imports,code,code_digest,code_uid,script,binding,receive_mode,*extra=sys.argv[1:]\n"
        "sys.prefix=sys.exec_prefix=venv\n"
        "sys.path[:0]=[code,imports]\n"
        "sys.dont_write_bytecode=True\n"
        "sys.pycache_prefix=imports+'/.disabled-bytecode'\n"
        "from pathlib import Path\n"
        "try:\n"
        " from clusterctl import onboarding_sdk,onboarding_code_successor\n"
        " parameters=onboarding_code_successor.sdk_parameters(Path(code),uid=int(code_uid))\n"
        " if not parameters: raise RuntimeError('qualified receiving SDK required')\n"
        " onboarding_sdk.qualified_startup(Path(venv),Path(code),code_digest=code_digest,code_uid=int(code_uid),**parameters)\n"
        "except Exception as error:\n"
        " import json\n"
        " print(json.dumps({'error':type(error).__name__}),file=sys.stderr)\n"
        " raise SystemExit(1)\n"
        "sys.path.insert(0,os.path.dirname(script))\n"
        "sys.argv=[script,'--binding',binding]+([receive_mode] if receive_mode else [])+extra\n"
        "runpy.run_path(script,run_name='__main__')\n"
    )
    return [
        command[0],
        "-B",
        "-I",
        "-S",
        "-c",
        bootstrap,
        *command[6:9],
        command[11],
        command[13],
        script,
        str(binding),
        next((flag for active, flag in zip(
            modes, ("--receive", "--inbox", "--respond", "--response-status",
                    "--native-owner", "--body-status", "--we-read", "--we-return",
                    "--we-baseline", "", "--members"),
        ) if active), ""),
    ] + (["--funding-binding", str(funding_binding)] if native_owner_only else []) + (
        ["--we-origin", we_origin_recipient] if we_origin_recipient is not None else []
    )


def host_failure(error):
    """The only failure record the owner reads: a class and a stable code."""
    record = {"error": type(error).__name__}
    if reason_code(getattr(error, "reason", None)):
        record["reason"] = error.reason
    return record


def write_host_outcome(result):
    output = canonical(result)
    if len(output.encode()) > 65536:
        raise MatrixExecutionError("Bounded host outcome required")
    print(output)


def main(*, clock=time.time, monotonic=time.monotonic):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binding", type=Path, required=True)
    parser.add_argument(
        "--native-connection",
        type=Path,
        help="Current owner-local receiving SDK connection; no model/request selection",
    )
    parser.add_argument("--funding-binding", type=Path,
                        help="Private operator-selected native accounting binding")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--native-owner", action="store_true",
                       help="One bounded native account-owner pipe session")
    modes.add_argument(
        "--receive",
        action="store_true",
        help="Inspect one retained selected reply page; never send",
    )
    modes.add_argument(
        "--inbox",
        action="store_true",
        help="Read one owner-selected new-message page; never send",
    )
    modes.add_argument(
        "--respond",
        action="store_true",
        help="Submit one owner-retained response intent",
    )
    modes.add_argument(
        "--response-status",
        action="store_true",
        help="Inspect that retained intent; never send",
    )
    modes.add_argument("--body-status", action="store_true",
                       help="Read authenticated Matrix body metadata; never send")
    modes.add_argument("--we-read", action="store_true",
                       help="Read one exact original and its same-being intake receipt")
    modes.add_argument("--we-return", action="store_true",
                       help="Submit one retained return to the original same-being author")
    modes.add_argument("--we-origin", metavar="EMBODIMENT_ID",
                       help="Submit one retained original to the configured recipient")
    modes.add_argument("--we-baseline", action="store_true",
                       help="Pin the current observation frontier without reading past messages")
    modes.add_argument("--members", action="store_true",
                       help="Read this host's adopted signed tribe membership; never send")
    args = parser.parse_args()
    if args.native_connection is not None:
        command = receiving_command(
            args.native_connection,
            args.binding,
            receive_only=args.receive,
            inbox_only=args.inbox,
            respond_only=args.respond,
            response_status_only=args.response_status,
            native_owner_only=args.native_owner, body_status_only=args.body_status,
            we_read_only=args.we_read, we_return_only=args.we_return,
            we_baseline_only=args.we_baseline,
            we_origin_recipient=args.we_origin,
            funding_binding=args.funding_binding,
            members_only=args.members,
        )
        os.execv(command[0], command)
    if args.native_owner:
        if args.funding_binding is None:
            raise MatrixExecutionError("Private native funding binding required")
        value = read_native_owner_start()
        client = configured_client(args.binding, value["source"], required_methods=("messaging.inbox",))
        native_owner_session(value, client, args.funding_binding, clock=clock, monotonic=monotonic)
        return
    raw = sys.stdin.buffer.read(65537)
    if len(raw) > 65536:
        raise MatrixExecutionError("Bounded controller status required")
    if args.members:
        value = closed(strict_json(raw), ("source",))
        # The selected owner binding is checked as for every other mode.
        configured_client(args.binding, value["source"], required_methods=())
        write_host_outcome(adopted_members(value, args.binding))
        return
    if args.we_baseline:
        value = closed(strict_json(raw), ("source", "thread_id"))
        client = configured_client(args.binding, value["source"], same_being=True)
        write_host_outcome(we_baseline(value, client, timeout=host_timeout()))
        return
    if args.we_origin is not None:
        value = closed(strict_json(raw), ("source", "body", "request_id", "thread_id", "text"))
        client = configured_client(args.binding, value["source"], same_being=True)
        write_host_outcome(we_origin(value, client, timeout=host_timeout(), recipient=args.we_origin))
        return
    if args.we_read or args.we_return:
        fields = ("source", "body", "original")
        if args.we_return:
            fields += ("send_id", "text")
        value = closed(strict_json(raw), fields)
        client = configured_client(args.binding, value["source"], same_being=True)
        write_host_outcome(we_conversation(value, client, timeout=host_timeout(), respond=args.we_return))
        return
    value = closed(
        strict_json(raw),
        ("source", "channel_id", "parent", "send_id", "text", "effect_not_after_ms")
        if args.respond or args.response_status
        else ("source",)
        if args.body_status
        else ("source", "channel_id", "after", "limit")
        if args.inbox
        else ("status", "source", "after", "limit")
        if args.receive
        else ("status", "source"),
    )
    operation = (
        (
            lambda value, client, timeout: respond(
                value, client, timeout=timeout, inspect_only=args.response_status
            )
        )
        if args.respond or args.response_status
        else body_status
        if args.body_status
        else inbox
        if args.inbox
        else receive
        if args.receive
        else send
    )
    required = (
        ("messaging.inbox", "messaging.reply")
        if args.respond
        else ()
        if args.body_status
        else ("messaging.delivery",)
        if args.response_status
        else ("messaging.inbox",)
        if args.inbox
        else ("messaging.inbox", "messaging.delivery")
        if args.receive
        else ("messaging.send",)
    )
    client = configured_client(args.binding, value["source"], required_methods=required,
                               body_status_only=args.body_status)
    result = operation(value, client, timeout=host_timeout())
    write_host_outcome(result)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        # Credentials, original text, local paths and SDK diagnostics stay local.
        print(json.dumps(host_failure(error)), file=sys.stderr)
        raise SystemExit(1)
