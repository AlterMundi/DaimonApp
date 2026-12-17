#!/usr/bin/env python3
"""Console forwarder delivery accounting, with injected Gateway failures.

No Gateway, console or model: the owner control is a fake that refuses,
times out or loses its acknowledgement on demand.
"""
import importlib.util
import json
import os
import tempfile
import unittest
import uuid
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("forwarder", Path(__file__).with_name("console-forwarder.py"))
forwarder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(forwarder)


def reply(text, ident=None, **extra):
    return dict({"type": "assistant", "uuid": ident or str(uuid.uuid4()), "isSidechain": False,
                 "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}, **extra)


class Gateway:
    """Fake owner control. `plan` holds outcomes for successive calls:
    "ok", "refused" (non-zero exit) or "lost_ack" (accepted, reported as a failure)."""

    def __init__(self, plan=()):
        self.plan = list(plan)
        self.published = {}
        self.calls = []

    def __call__(self, gateway, config, chat, thread, source, text, meta=""):
        self.calls.append(source)
        self.metas = getattr(self, "metas", []) + [meta]
        outcome = self.plan.pop(0) if self.plan else "ok"
        if outcome in ("ok", "lost_ack"):
            # Gateway deduplicates by source: a repeated source publishes once.
            self.published.setdefault(source, text)
        return outcome == "ok"


class Forwarder(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.state = Path(self.directory.name)
        self.transcript = self.state / "native.jsonl"
        self.transcript.write_text("")
        (self.state / "transcript-path").write_text(str(self.transcript))
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)

    def tearDown(self):
        self.directory.cleanup()

    def append(self, *rows):
        with self.transcript.open("a") as stream:
            for row in rows:
                stream.write(json.dumps(row) + "\n")

    def step(self, gateway):
        return forwarder.step(self.state, "100", "7", "gw", "cfg", None, self.cursor, self.transcript, send=gateway)

    def saved(self):
        return json.loads((self.state / "forwarder-cursor").read_text())

    def test_a_refused_post_keeps_the_reply_and_everything_after_it(self):
        first, second = reply("first"), reply("second")
        self.append(first, second)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["first"])
        self.assertEqual(self.saved()["pending"], second["uuid"])
        # The cursor stays at the start of the refused reply.
        self.assertEqual(self.saved()["offset"], len(json.dumps(first)) + 1)
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["first", "second"])
        self.assertIsNone(self.saved()["pending"])
        self.assertEqual(self.saved()["offset"], self.transcript.stat().st_size)

    def test_a_lost_acknowledgement_is_retried_and_published_once(self):
        only = reply("answer")
        self.append(only)
        gateway = Gateway(["lost_ack"])
        self.assertFalse(self.step(gateway))
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.calls, [only["uuid"], only["uuid"]])
        self.assertEqual(list(gateway.published.values()), ["answer"])

    def test_a_pending_reply_survives_a_turn_starting_and_a_restart(self):
        held = reply("before the turn")
        self.append(held)
        self.assertFalse(self.step(Gateway(["refused"])))
        (self.state / "turn-active").write_text("")
        # A restarted forwarder reads the same pending reply from its cursor.
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        self.append(reply("collected by the Gateway turn"))
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["before the turn"])

    def test_a_long_reply_is_sent_whole_in_ordered_parts(self):
        text = "\n".join(f"line {index} " + "x" * 90 for index in range(120))
        long = reply(text)
        self.append(long)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(self.saved()["done"], 1)
        self.assertTrue(self.step(gateway))
        parts = list(gateway.published.values())
        self.assertGreater(len(parts), 2)
        self.assertTrue(all(len(part) <= forwarder.PART_CHARS for part in parts))
        self.assertEqual("".join(parts).replace("\n", ""), text.replace("\n", ""))
        sources = list(gateway.published)
        self.assertEqual(sources[0], long["uuid"])
        self.assertEqual(len(set(sources)), len(sources))
        # Part sources are stable across restarts, so a retry deduplicates.
        self.assertEqual(sources, forwarder.part_sources(long["uuid"], len(parts)))
        # The first part was not posted again after the refusal of the second.
        self.assertEqual(gateway.calls.count(long["uuid"]), 1)

    def calls_tool(self, text, ident=None):
        return {"type": "assistant", "uuid": ident or str(uuid.uuid4()), "isSidechain": False,
                "message": {"stop_reason": "tool_use", "content": [{"type": "text", "text": text}]}}

    def test_explicit_updates_are_published_once_each_and_narration_never(self):
        # Nicolás, 2026-12-10: progress the model means for the human while it
        # keeps working is posted as its own message; tool narration is not.
        (self.state / "turn-active").write_text("")
        narration = self.calls_tool("Let me check the tests.")
        updates = self.calls_tool("Checking.\n[Gateway update]\nTests pass.\n[Gateway end update]\n"
                                  "[Gateway update]\nOpening the PR.\n[Gateway end update]")
        unclosed = self.calls_tool("[Gateway update]\nNever closed.")
        side = dict(self.calls_tool("[Gateway update]\nSubagent.\n[Gateway end update]"), isSidechain=True)
        self.append(narration, updates, unclosed, side)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(self.saved()["pending"], updates["uuid"])
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["Tests pass.", "Opening the PR."])
        sources = forwarder.update_sources(updates["uuid"], 2)
        self.assertEqual(list(gateway.published), sources)
        self.assertEqual(gateway.calls, [sources[0], sources[1], sources[1]])
        self.assertTrue(all(f"first={source}" in meta for source, meta in zip(gateway.calls, gateway.metas)))
        # Read again from the start (a restart without a cursor): Gateway's
        # dedup by the derived source keeps each update published once.
        self.cursor = {"path": str(self.transcript), "offset": 0, "scanned": 0, "pending": None,
                       "done": 0, "prompt": False}
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["Tests pass.", "Opening the PR."])
        # A finished reply is still published whole, update markers included.
        self.assertEqual(forwarder.update_blocks("a\n[Gateway update]\nb\n[Gateway end update]\nc"),
                         (["b"], "a\nc"))
        self.assertEqual(forwarder.progress_updates(reply("[Gateway update]\nx\n[Gateway end update]")), [])

    def close_turn(self):
        # The worker writes forward-from before it removes turn-active.
        (self.state / "forward-from").write_text(str(self.transcript.stat().st_size))
        (self.state / "turn-active").unlink()

    def turns(self, *rows):
        """What the worker records: [start, end] of each turn, end None while it runs."""
        (self.state / forwarder.TURN_ROWS).write_text(json.dumps([[self.transcript.name, *row] for row in rows]))

    def size(self):
        return self.transcript.stat().st_size

    def test_two_turns_that_close_before_one_pass_keep_what_lies_between_them(self):
        self.append(reply("answer 1"))
        first = self.size()
        self.append(reply("background report"))
        second = self.size()
        self.append({"type": "user", "uuid": "p", "message": {"content": "[Gateway original x]\nHola"}}, reply("answer 2"))
        end = self.size()
        self.append(reply("report after it"))
        (self.state / "forward-from").write_text(str(end))
        gateway = Gateway()

        def restarted(outcome):
            self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
            gateway.plan = [outcome]
            return self.step(gateway)
        self.cursor.update(offset=0, scanned=0)
        forwarder.save_state(self.state / "forwarder-cursor", self.cursor)
        # The second turn still runs: only its own rows wait for it.
        (self.state / "turn-active").write_text("x")
        self.turns([0, first], [second, None])
        self.assertEqual([restarted(outcome) for outcome in ("refused", "lost_ack", "ok")], [False, False, True])
        self.assertEqual(list(gateway.published.values()), ["background report"])
        self.turns([0, first], [second, end])
        (self.state / "turn-active").unlink()
        self.assertEqual([restarted(outcome) for outcome in ("refused", "ok", "ok")], [False, True, True])
        self.assertEqual(list(gateway.published.values()), ["background report", "report after it"])
        self.assertEqual(self.saved()["offset"], self.size())

    def test_rows_of_unknown_owner_are_neither_passed_over_nor_posted(self):
        self.append(reply("background report"), reply("answer"))
        self.turns()
        (self.state / forwarder.TURN_ROWS).unlink()
        (self.state / forwarder.TURN_ROWS).mkdir()
        gateway = Gateway()
        self.assertFalse(self.step(gateway))
        self.assertEqual((gateway.calls, self.cursor["offset"]), ([], 0))

    def test_the_text_after_a_marked_reply_is_offered_again_as_itself(self):
        row = reply("[Gateway reply x]\nSí.\n[Gateway end reply x]\n" + "\n".join(f"line {n} " + "x" * 90 for n in range(60)))
        rest = row["message"]["content"][0]["text"].split("end reply x]\n")[1]
        self.append(row)
        self.interim(row, text=rest)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), forwarder.split_reply(rest))

    def test_the_rows_of_another_transcript_s_turns_hide_nothing(self):
        self.append(reply("a report here"))
        self.turns()
        (self.state / forwarder.TURN_ROWS).write_text(json.dumps([["other.jsonl", 0, 9999], ["other.jsonl", 9999, None]]))
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["a report here"])

    def interim(self, row, publish=True, text=None):
        item = {"source": row["uuid"], "publish": publish}
        if text is not None:
            item["text"] = text
        with (self.state / forwarder.INTERIM_REPLIES).open("a") as stream:
            stream.write(json.dumps(item) + "\n")

    def test_replies_collected_by_a_gateway_turn_and_side_threads_are_not_forwarded(self):
        (self.state / "turn-active").write_text("")
        self.append(reply("collected"), reply("side", isSidechain=True))
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.close_turn()
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {})

    def test_complete_replies_inside_a_long_turn_are_published_once_each(self):
        # Refactor, 2026-12-09: "Eko is ready" (19:55) was replaced by the
        # turn's last reply and never reached the human.
        (self.state / "turn-active").write_text("")
        started, ready, answer = reply("started"), reply("Eko is ready"), reply("answer")
        self.append(started, ready)
        gateway = Gateway()
        # Not yet settled by the worker: the cursor waits at the reply.
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {})
        self.assertEqual(self.saved()["offset"], 0)
        self.interim(started)
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {started["uuid"]: "started"})
        self.append(answer)
        self.interim(ready)
        self.assertTrue(self.step(gateway))
        self.close_turn()
        self.assertTrue(self.step(gateway))
        self.assertTrue(self.step(gateway))
        # The turn publishes its own answer; each other reply goes once.
        self.assertEqual(gateway.published, {started["uuid"]: "started", ready["uuid"]: "Eko is ready"})
        self.assertEqual(gateway.calls, [started["uuid"], ready["uuid"]])

    def test_a_reply_listed_after_its_turn_closed_and_a_published_correction(self):
        (self.state / "turn-active").write_text("")
        first, correction, answer = reply("first"), reply("[Gateway reply x]\nSí."), reply("answer")
        self.append(first, correction, answer)
        self.interim(first)
        self.interim(correction, publish=False)
        self.close_turn()
        later = reply("goal continuation after the turn")
        self.append(later)
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["first", "goal continuation after the turn"])

    def test_the_text_after_a_published_marked_reply_is_posted_once(self):
        # Refactor, 2026-12-10 (turn 13609): only the marked block reached the
        # human; the explanation written after its end marker was lost.
        (self.state / "turn-active").write_text("")
        marked = reply("[Gateway reply x]\nShort answer.\n[Gateway end reply x]\n\nThe explanation.")
        self.append(marked, reply("answer"))
        self.interim(marked, text="The explanation.")
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.close_turn()
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {marked["uuid"]: "The explanation."})
        self.assertEqual(gateway.calls, [marked["uuid"]])

    def test_a_refused_interim_reply_is_retried_while_the_turn_runs(self):
        (self.state / "turn-active").write_text("")
        ready = reply("Eko is ready")
        self.append(ready, reply("answer"))
        self.interim(ready)
        gateway = Gateway(["refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(self.saved()["pending"], ready["uuid"])
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {ready["uuid"]: "Eko is ready"})

    def test_an_old_cursor_file_is_read_and_upgraded(self):
        self.append(reply("old"))
        size = self.transcript.stat().st_size
        (self.state / "forwarder-cursor").write_text(json.dumps({"path": str(self.transcript), "offset": size}))
        cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        self.assertEqual((cursor["offset"], cursor["scanned"], cursor["pending"]), (size, size, None))
        self.assertEqual(forwarder.load_cursor(self.state / "forwarder-cursor", self.transcript), size)



class Receipts(Gateway):
    """Fake owner control with receipts: a correction's reply (steer=) gets
    `steer`, or the next of `plan`; topic text is published."""

    def __init__(self, steer="new", plan=()):
        super().__init__(plan)
        self.steer, self.replies = steer, []

    def __call__(self, gateway, config, chat, thread, source, text, meta=""):
        if "steer=" not in meta:
            return super().__call__(gateway, config, chat, thread, source, text, meta), {"receipt": "new"}
        self.replies.append((meta, text))
        outcome = self.plan.pop(0) if self.plan else self.steer
        return (False, {}) if outcome == "lost_ack" else (True, {"receipt": outcome})


class MarkedReplies(Forwarder):
    """A marked reply block is never topic text, on any path: only its
    correction's own delivery publishes it, and only the rest is the topic's."""
    block = "[Gateway reply {sid}]\nFor the caller.\n[Gateway end reply {sid}]"

    def offered(self, text, gateway):
        sid = str(uuid.uuid4())
        row = reply(text.format(sid=sid))
        self.append(row)
        return sid, row, self.step(gateway)

    def test_a_marked_only_reply_whose_owner_gateway_cannot_establish_stays_unresolved(self):
        gateway = Receipts(steer="none")
        sid, _, done = self.offered(self.block, gateway)
        self.assertTrue(done)
        self.assertEqual(gateway.replies, [(f"steer={sid},session=native", "For the caller.")])
        self.assertEqual(gateway.published, {})

    def test_only_the_human_rest_of_a_mixed_reply_is_topic_text(self):
        gateway = Receipts()
        sid, row, done = self.offered(self.block + "\n\nFor you.", gateway)
        self.assertTrue(done)
        self.assertEqual(gateway.replies, [(f"steer={sid},session=native", "For the caller.")])
        self.assertEqual(gateway.published, {row["uuid"]: "For you."})

    def held_then_next(self, row):
        """`row` stays unresolved; the next unrelated answer still goes out,
        also after a reload of the cursor."""
        following = reply("The next answer.")
        self.append(row, following)
        gateway = Receipts()
        self.assertTrue(self.step(gateway))
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        self.assertTrue(self.step(gateway))
        self.assertEqual((gateway.replies, gateway.published), ([], {following["uuid"]: "The next answer."}))
        self.assertEqual(self.saved()["offset"], self.transcript.stat().st_size)
        held = [json.loads(line) for line in (self.state / forwarder.UNRESOLVED).read_text().splitlines()]
        self.assertEqual([item["source"] for item in held], [row["uuid"]])

    def test_a_reply_nested_in_an_update_of_a_tool_call_is_held(self):
        nested = "[Gateway update]\n" + self.block.format(sid=uuid.uuid4()) + "\n[Gateway end update]"
        self.held_then_next(reply(nested, message={"stop_reason": "tool_use", "content": [
            {"type": "text", "text": nested}, {"type": "tool_use", "name": "Bash", "input": {}}]}))

    def test_an_indented_marker_after_human_text_is_held(self):
        block = "\n".join("  " + line for line in self.block.format(sid=uuid.uuid4()).splitlines())
        self.held_then_next(reply("Hello.\n" + block))

    def test_a_block_with_a_placeholder_id_is_held(self):
        self.held_then_next(reply(self.block.format(sid="abc")))

    def test_an_empty_marked_reply_is_held(self):
        for body in ("", "   "):
            self.held_then_next(reply("[Gateway reply {sid}]\n{body}\n[Gateway end reply {sid}]".format(
                sid=uuid.uuid4(), body=body).replace("\n\n", "\n")))
            (self.state / forwarder.UNRESOLVED).unlink()

    def test_a_draft_quoted_in_an_unresolved_block_never_takes_the_answer(self):
        # Round 6: a reply to H quoted inside a session's block that is never
        # closed, or inside an indented outer block, was offered as H's answer;
        # Gateway then took it and the genuine answer got "same".
        for index, (opening, closing) in enumerate((("", None), ("Intro.\n  ", "  "))):
            if index:
                self.tearDown()
                self.setUp()
            session, human = str(uuid.uuid4()), str(uuid.uuid4())
            draft = (f"{opening}[Gateway reply {session}]\nQuoting a draft:\n"
                     f"[Gateway reply {human}]\nDraft.\n[Gateway end reply {human}]")
            if closing is not None:
                draft += f"\n{closing}[Gateway end reply {session}]"
            gateway = Receipts()
            taken = set()

            def correction(gw, config, chat, thread, source, text, meta=""):
                if "steer=" not in meta:
                    return gateway(gw, config, chat, thread, source, text, meta)
                steer = meta.split(",")[0][6:]
                gateway.replies.append((steer, text))
                kind = "same" if steer in taken else "new"
                taken.add(steer)
                return True, {"receipt": kind}
            self.append(reply(draft))
            self.assertTrue(self.step(correction))
            self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
            genuine = reply(f"[Gateway reply {human}]\nGenuine.\n[Gateway end reply {human}]")
            self.append(genuine, reply("Unrelated."))
            self.assertTrue(self.step(correction))
            self.assertEqual(gateway.replies, [(human, "Genuine.")], opening)
            self.assertEqual(list(gateway.published.values()), ["Unrelated."], opening)

    def test_a_block_over_gateway_s_bound_is_held(self):
        oversize = "[Gateway reply {sid}]\n" + "x" * 65537 + "\n[Gateway end reply {sid}]"
        self.held_then_next(reply(oversize.format(sid=uuid.uuid4())))

    def test_a_reply_its_turn_can_still_deliver_waits(self):
        gateway = Receipts(steer="running")
        _, _, done = self.offered(self.block + "\n\nFor you.", gateway)
        self.assertTrue(done)
        self.assertEqual((gateway.published, self.saved()["offset"]), ({}, 0))

    def test_a_restarted_forwarder_offers_the_block_again_and_publishes_the_rest_once(self):
        gateway = Receipts(plan=["lost_ack"])
        sid, row, done = self.offered(self.block + "\n\nFor you.", gateway)
        self.assertFalse(done)
        self.assertEqual(gateway.published, {})
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        gateway.steer = "same"
        self.assertTrue(self.step(gateway))
        self.assertEqual([text for _, text in gateway.replies], ["For the caller."] * 2)
        self.assertEqual(gateway.published, {row["uuid"]: "For you."})
        self.assertTrue(self.step(gateway))
        self.assertEqual(len(gateway.replies), 2)


class FirstWords(unittest.TestCase):
    """The first words of a turn a paired human opened (#1687): found in the
    transcript, posted once, and done only with Gateway's receipt."""

    append, calls_tool, step = Forwarder.append, Forwarder.calls_tool, Forwarder.step

    def setUp(self):
        Forwarder.setUp(self)
        self.addCleanup(self.directory.cleanup)
        self.offers, self.held, self.answers = [], {}, []
        (self.state / "turn-active").write_text("")
        self.turn = self.open()

    def open(self, created=1000):
        turn = str(uuid.uuid4())
        (self.state / f"first-words-{turn}.json").write_text(json.dumps({
            "turn": turn, "transcript": str(self.transcript), "offset": self.transcript.stat().st_size,
            "createdAt": created, "answered": None, "audience": "human", "notice": None}))
        (self.state / "turn-active").write_text(turn)
        return turn

    def prompt(self, turn=None, text="Arreglá el login.", **row):
        self.append({"type": "user", "uuid": str(uuid.uuid4()),
                     "message": {"content": f"[Gateway original {turn or self.turn}]\n{text}"}, **row})

    def queued(self, text, sid=None, wrapped=False):
        packet = f"[Gateway original {sid or uuid.uuid4()}]\n{text}"
        if wrapped:
            packet = f'\n\n<pasted_content id="e8e6">\n{packet}\n</pasted_content id="e8e6">'
        self.append({"type": "attachment", "attachment": {"type": "queued_command", "prompt": packet}})

    def send(self, gateway, config, chat, thread, source, text, meta=""):
        """Gateway's owner control: `answers` holds what it does next; by default
        it retains a source once and says whether it already held it."""
        self.offers.append((source, text, meta))
        answer = self.answers.pop(0) if self.answers else "ok"
        if answer in ("ok", "lost"):
            # A steer's reply is one per steer, whoever offers it and from which row.
            source = meta.split(",")[0] if meta.startswith("steer=") else source
            kind = "same" if source in self.held else "new"
            self.held.setdefault(source, text)
            return (False, {}) if answer == "lost" else (True, {"queued": True, "receipt": kind})
        return answer

    def words(self, now=1001):
        return forwarder.first_words_step(self.state, "100", "7", "gw", "cfg", send=self.send, now=now)

    def record(self, turn=None):
        path = self.state / f"first-words-{turn or self.turn}.json"
        return json.loads(path.read_text()) if path.exists() else None

    def answered(self, turn=None):
        return self.record(turn)["answered"]

    def silent(self, turn=None):
        """The guard let the tools run although the human has seen nothing."""
        (self.state / f"first-words-{turn or self.turn}.unheard").touch()

    def told(self, turn=None):
        """How often the system notice of this turn was offered."""
        source = str(uuid.uuid5(uuid.UUID(turn or self.turn), "unheard"))
        self.assertEqual({text for offered, text, _ in self.offers if offered == source} - {forwarder.UNHEARD_NOTICE}, set())
        return [offered for offered, _, _ in self.offers].count(source)

    def test_they_are_posted_once_also_when_the_acknowledgement_was_lost(self):
        self.assertIsNone(self.words())  # Nothing in the transcript yet.
        self.prompt()
        row = self.calls_tool("Entendí. Lo reviso.")
        row["timestamp"] = "2026-12-16T10:00:00Z"
        self.append(row, self.calls_tool("Later narration."))
        self.answers = [(False, {}), "lost"]
        self.assertIs(self.words(), False)
        self.assertIs(self.words(), False)
        self.assertIsNone(self.answered())
        self.assertTrue(self.words())  # "same": it was retained the second time.
        self.assertEqual(self.answered(), "words")
        self.assertTrue(self.words())
        self.assertEqual(self.held, {row["uuid"]: "Entendí. Lo reviso."})
        self.assertEqual(len(self.offers), 3)
        self.assertEqual(self.offers[0][2], f"at=1797415200,first={row['uuid']},prompt=1")
        # The ordinary pass leaves the same row as narration.
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.calls, [])
        # The record is kept for the running turn and goes with it.
        (self.state / "turn-active").unlink()
        self.assertTrue(self.words())
        self.assertIsNone(self.record())

    def test_an_exit_status_without_a_receipt_keeps_the_words(self):
        self.prompt()
        self.append(self.calls_tool("Entendí. Lo reviso."))
        self.answers = [(True, {"queued": False, "receipt": "none"}), (True, {"queued": False}), (True, {}), True]
        for _ in range(4):
            self.assertIs(self.words(), False)
            self.assertIsNone(self.answered())
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), len(self.held)), ("words", 1))
        self.assertEqual(len({source for source, _, _ in self.offers}), 1)

    def test_only_the_unresolved_parts_of_long_words_are_offered_again(self):
        self.prompt()
        row = self.calls_tool("\n".join(f"line {index} " + "x" * 90 for index in range(120)))
        self.append(row)
        self.answers = ["ok", (True, {"queued": False})]
        self.assertIs(self.words(), False)
        self.assertTrue(self.words())
        sources = [source for source, _, _ in self.offers]
        self.assertEqual(sources[1], sources[2])
        self.assertEqual(list(self.held), forwarder.part_sources(row["uuid"], len(self.held)))
        self.assertEqual(sources.count(row["uuid"]), 1)

    def test_suppressed_words_answer_nothing_and_the_system_says_so(self):
        self.prompt()
        self.append(self.calls_tool("Entendí. Lo reviso."))
        self.answers = [(True, {"queued": False, "suppressed": True, "receipt": "suppressed"})]
        self.assertIsNone(self.words())
        self.assertEqual((self.answered(), self.record()["notice"], self.told()), (None, "told", 1))
        self.append(self.calls_tool("Encontré la causa."))  # Later words still reach the human, once.
        self.assertTrue(self.words())
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), len(self.offers)), ("words", 3))

    def test_they_are_recovered_from_the_transcript_after_the_worker_died(self):
        # The worker died right after it typed the original; the next turn of
        # another author already runs.
        self.prompt()
        self.append(self.calls_tool("Entendí. Lo reviso."), reply("The answer."))
        (self.state / "turn-active").write_text(str(uuid.uuid4()))
        self.assertTrue(self.words())
        self.assertEqual(list(self.held.values()), ["Entendí. Lo reviso."])

    SESSION = "[attributed session context]\n[Interaction controller]\nA session's request"

    def test_a_session_input_read_before_them_keeps_them_in_the_console(self):
        for quote in ("", "\n[Gateway original {turn}]\nArreglá el login.",
                      '\n<pasted_content id="e8e6">\n[Gateway original {turn}]\nx\n</pasted_content id="e8e6">'):
            for wrapped in (False, True):
                turn = self.open()
                self.prompt(turn)
                self.queued(self.SESSION + quote.format(turn=turn), wrapped=wrapped)
                self.append(self.calls_tool("For the session."))
                self.assertIsNone(self.words(), (quote, wrapped))
                record = self.record(turn)
                self.assertEqual((record["audience"], record["answered"], self.offers), ("withheld", None, []))

    def test_withheld_text_is_no_answer_and_the_system_says_so_once(self):
        self.prompt()
        self.queued(self.SESSION)
        self.append(self.calls_tool("For the session."))
        self.assertIsNone(self.words())
        self.silent()
        self.assertIsNone(self.words())
        self.assertIsNone(self.words())
        self.assertEqual((self.record()["notice"], self.told(), len(self.offers)), ("told", 1, 1))
        # What the model writes for the human explicitly still reaches the human.
        self.append(self.calls_tool("Private.\n[Gateway update]\nEntendí: login.\n[Gateway end update]"))
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), self.offers[-1][1], len(self.offers)), ("words", "Entendí: login.", 2))

    def test_a_human_steer_that_quotes_a_session_s_packet_changes_no_audience(self):
        self.prompt()
        self.queued(f"Mirá esto:\n[Gateway original {uuid.uuid4()}]\n{self.SESSION}")
        self.queued(f"[Gateway original {self.turn}]\nY esto", wrapped=True)
        self.append(self.calls_tool("Entendí."))
        self.assertTrue(self.words())
        self.assertEqual((self.record()["audience"], self.answered()), ("human", "words"))

    def test_packets_claude_code_submits_as_one_prompt_are_all_read(self):
        block = '\n\n<pasted_content id="e8e6">\n[Gateway original {}]\n{}\n</pasted_content id="e8e6">'
        self.append({"type": "user", "uuid": str(uuid.uuid4()), "message": {
            "content": block.format(uuid.uuid4(), self.SESSION) + block.format(self.turn, "Arreglá el login.")}})
        self.append(self.calls_tool("For whom?"))
        self.assertIsNone(self.words())
        self.assertEqual((self.record()["root"], self.record()["audience"], self.offers), (True, "withheld", []))
        # An original of the human that stayed in the composer goes in with the next one.
        first, second = self.open(created=1001), self.open(created=1002)
        self.append({"type": "user", "uuid": str(uuid.uuid4()), "message": {
            "content": block.format(first, "Uno.") + block.format(second, "Dos.")}})
        self.append(self.calls_tool("Entendí los dos."))
        self.words()
        self.assertEqual((self.record(first), self.answered(second)), (None, "words"))
        self.assertEqual([text for _, text, _ in self.offers], ["Entendí los dos."])

    def test_a_human_steer_or_a_background_notice_before_them_changes_nothing(self):
        self.prompt()
        self.queued("Y el logout también.")
        self.append({"type": "attachment", "attachment": {
            "type": "queued_command", "prompt": "<task-notification>done</task-notification>"}},
            self.calls_tool("Subagent text.") | {"isSidechain": True},
            self.calls_tool("Entendí: login y logout."))
        self.assertTrue(self.words())
        self.assertEqual(list(self.held.values()), ["Entendí: login y logout."])

    def test_a_finished_reply_is_not_posted_twice(self):
        self.prompt()
        self.append(reply("The answer."))
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), self.offers), ("answer", []))

    def alone(self):
        for opening in self.state.glob("first-words-*"):
            opening.unlink()

    def steered(self, body="¿Y?", rows=1):
        """A turn whose first words are the marked reply to a steer in it."""
        self.alone()
        turn, steer = self.open(), str(uuid.uuid4())
        self.prompt(turn)
        self.queued(body, steer)
        for _ in range(rows):
            self.append(self.calls_tool(f"[Gateway reply {steer}]\nSí.\n[Gateway end reply {steer}]"))
        return turn, steer

    def test_a_session_s_reply_nested_with_an_update_never_becomes_words(self):
        # Either nesting order, with the turn running or closed: only the
        # correction's own route may carry the private text; the human's
        # update next to it goes to the topic once.
        for order in ("update outside", "reply outside"):
            for active in (True, False):
                self.setUp()
                turn, steer = self.open(), str(uuid.uuid4())
                self.prompt(turn)
                self.queued(self.SESSION, steer)
                reply_block = f"[Gateway reply {steer}]\n{{}}\n[Gateway end reply {steer}]"
                update = "[Gateway update]\n{}\n[Gateway end update]"
                nested = (update.format(reply_block.format("Private.")) if order == "update outside"
                          else reply_block.format(update.format("Private.")))
                self.append(self.calls_tool(nested), self.calls_tool(update.format("Mirando.")))
                if not active:
                    (self.state / "turn-active").unlink()
                self.words()
                self.step(self.send)
                topic = [text for _, text, meta in self.offers if "steer=" not in meta]
                self.assertFalse(any("Private." in text for text in topic), (order, active, self.offers))
                # One source, so Gateway publishes it once.
                mirando = {source for source, text, meta in self.offers if text == "Mirando."}
                self.assertEqual(len(mirando), 1, (order, active, self.offers))

    def test_a_marked_reply_to_another_session_says_nothing_to_the_human(self):
        turn, _ = self.steered(self.SESSION)
        self.words()
        self.assertEqual((self.answered(turn), self.offers), (None, []))

    def test_a_steer_s_marked_reply_counts_only_once_gateway_holds_it(self):
        # The worker dies before or after its steer_reply, with the notice owed.
        for handed_over in (False, True):
            turn, steer = self.steered()
            self.silent(turn)
            self.offers, self.held = [], {}
            running = (True, {"queued": False, "receipt": "running"})
            self.answers = [(False, {}), (False, {}), running, running]
            self.assertIs(self.words(), False)  # Gateway is away, also for the notice.
            for _ in range(2):
                self.assertIsNone(self.words())  # Its worker may still hand it over.
                self.assertEqual((self.answered(turn), self.record(turn)["notice"]), (None, "owed"))
            if handed_over:
                self.held[f"steer={steer}"] = "Sí."
            (self.state / "turn-active").write_text(str(uuid.uuid4()))
            self.assertTrue(self.words(now=1001 + 3 * forwarder.OPENING_TTL_SECONDS))
            self.assertIsNone(self.record(turn))
            self.assertEqual(self.held, {f"steer={steer}": "Sí."})
            self.assertEqual(self.told(turn), 1)  # Only while Gateway was away.
            offered = [meta for _, _, meta in self.offers if meta.startswith("steer=")]
            self.assertEqual(offered, [f"steer={steer},session={self.transcript.stem}"] * 4)

    def test_a_steer_s_reply_gateway_cannot_take_leaves_the_notice_and_is_asked_for_less(self):
        turn, steer = self.steered()
        self.silent(turn)
        none = (True, {"queued": False, "receipt": "none"})
        self.answers = [none]
        self.assertIs(self.words(now=1001), False)
        self.assertEqual((self.answered(turn), self.record(turn)["notice"], self.told(turn)), (None, "told", 1))
        (self.state / "turn-active").unlink()
        late = 1001 + 2 * forwarder.OPENING_TTL_SECONDS
        self.answers = [none]
        self.assertIs(self.words(now=late), False)
        offers = len(self.offers)
        self.assertIsNone(self.words(now=late + 30))
        self.assertEqual(len(self.offers), offers)
        self.assertTrue(self.words(now=late + 61))
        self.assertEqual((self.held[f"steer={steer}"], self.record(turn)), ("Sí.", None))

    def test_each_steer_of_one_marked_reply_needs_its_own_receipt(self):
        turn, steer = self.steered(rows=0)
        other = str(uuid.uuid4())
        self.queued("¿Y esto?", other)
        self.append(self.calls_tool("\n".join(
            f"[Gateway reply {sid}]\nSí.\n[Gateway end reply {sid}]" for sid in (steer, other))))
        self.answers = ["ok", (False, {})]
        self.assertIs(self.words(), False)
        self.assertIsNone(self.answered(turn))
        self.assertTrue(self.words())
        self.assertEqual((self.answered(turn), sorted(self.held)), ("reply", sorted(f"steer={sid}" for sid in (steer, other))))

    def test_a_transcript_that_cannot_be_read_gives_no_opening_up(self):
        late = 1002 + forwarder.OPENING_TTL_SECONDS
        away = self.transcript.with_suffix(".away")

        def unreadable(kind):
            if kind == "missing":
                return os.replace(self.transcript, away), lambda: os.replace(away, self.transcript)
            if kind == "shorter":
                kept = self.transcript.read_bytes()
                self.transcript.write_bytes(b"")
                return None, lambda: self.transcript.write_bytes(kept)
            if kind == "torn":
                with self.transcript.open("a") as stream:
                    stream.write('{"type"')
                return None, lambda: self.transcript.write_bytes(self.transcript.read_bytes() + b': "x"}\n')
            broken = mock.patch.object(forwarder, "complete_rows", side_effect=OSError("I/O"))
            broken.start()
            return None, broken.stop

        for kind in ("missing", "shorter", "torn", "broken"):
            for active in (True, False):
                with self.subTest(kind=kind, active=active):
                    self.held = {}
                    self.alone()
                    turn = self.open()
                    self.prompt(turn)
                    if not active:
                        (self.state / "turn-active").unlink()
                    if kind == "torn":
                        self.words()
                    else:
                        self.append(self.calls_tool("Entendí."))
                        offset = self.record(turn)["offset"]
                    _, restore = unreadable(kind)
                    self.assertIsNone(self.words(now=late))
                    if kind != "torn":
                        self.assertEqual(self.record(turn)["offset"], offset)
                    self.assertIsNone(self.answered(turn))
                    restore()
                    if kind == "torn":
                        self.append(self.calls_tool("Entendí."))
                    self.assertTrue(self.words(now=late))
                    self.assertEqual(list(self.held.values()), ["Entendí."])
                    self.assertEqual(self.record(turn) is None, not active)

    def test_an_unreadable_turn_marker_retires_nothing(self):
        self.prompt()
        self.append(self.calls_tool("Entendí."))
        self.assertTrue(self.words())
        (self.state / "turn-active").unlink()
        (self.state / "turn-active").mkdir()
        self.assertIs(self.words(now=1002 + forwarder.OPENING_TTL_SECONDS), False)
        self.assertEqual(self.answered(), "words")

    def test_text_before_a_code_mode_call_is_words_not_the_turn_s_answer(self):
        self.prompt()
        row = self.calls_tool("Entendí. Lo reviso.")
        row["message"]["stop_reason"] = "stop_sequence"  # How Claude Code records some calls.
        self.append(row)
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), list(self.held)), ("words", [row["uuid"]]))

    def test_words_written_as_an_update_are_the_first_words_and_go_once(self):
        self.prompt()
        row = self.calls_tool("[Gateway update]\nEntendí. Lo reviso.\n[Gateway end update]")
        self.append(row)
        self.assertTrue(self.words())
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(self.held), gateway.calls)  # One source, so Gateway publishes it once.

    def test_a_silent_turn_never_takes_the_words_of_the_next_one(self):
        self.prompt()
        second = self.open(created=1001)
        self.prompt(second)
        self.append(self.calls_tool("Second turn."))
        self.assertTrue(self.words())
        self.assertIsNone(self.record())
        self.assertEqual(self.answered(second), "words")
        self.assertEqual(list(self.held.values()), ["Second turn."])

    def test_the_notice_survives_the_worker_the_turn_and_a_lost_acknowledgement(self):
        # The guard let a silent model work; worker and forwarder died.
        self.prompt()
        self.append(self.calls_tool("", ))
        self.silent()
        (self.state / "turn-active").write_text(str(uuid.uuid4()))
        self.answers = [(False, {}), "lost", (True, {"queued": False, "receipt": "none"})]
        for _ in range(3):
            self.assertIs(self.words(), False)
            self.assertEqual(self.record()["notice"], "owed")
            self.assertEqual(list(self.state.glob("*.unheard")), [])
        self.assertIs(self.words(now=1000 + 3 * forwarder.OPENING_TTL_SECONDS), True)
        self.assertEqual((self.told(), list(self.held.values())), (4, [forwarder.UNHEARD_NOTICE]))
        self.assertIsNone(self.record())

    def test_a_forwarder_that_dies_between_two_writes_neither_loses_nor_repeats_the_notice(self):
        self.prompt()
        self.silent()
        with mock.patch.object(Path, "unlink", side_effect=OSError("killed")), self.assertRaises(OSError):
            self.words()
        self.assertEqual((self.record()["notice"], self.told()), ("owed", 0))
        with mock.patch.object(forwarder, "save_opening", side_effect=OSError("killed")), self.assertRaises(OSError):
            self.words()
        self.assertEqual((self.record()["notice"], self.told()), ("owed", 1))
        self.assertIsNone(self.words())
        self.assertIsNone(self.words())
        self.assertEqual((self.record()["notice"], self.told(), len(self.held)), ("told", 2, 1))

    def test_a_real_answer_makes_the_notice_obsolete(self):
        for rows, answered in (([self.calls_tool("Entendí.")], "words"), ([reply("Listo.")], "answer")):
            turn = self.open()
            self.prompt(turn)
            self.append(*rows)
            self.silent(turn)
            self.words()
            self.assertEqual((self.answered(turn), self.told(turn)), (answered, 0))
        # Also when only a later turn of the human was answered.
        first = self.open(created=1001)
        self.prompt(first)
        self.silent(first)
        self.answers = [(False, {})]
        self.words()
        second = self.open(created=1002)
        self.prompt(second)
        self.append(self.calls_tool("Entendí todo."))
        self.answers = [(False, {})]
        self.words()
        self.words()
        self.assertEqual((self.told(first), self.record(first), self.answered(second)), (2, None, "words"))

    def test_a_reply_that_may_be_for_the_session_keeps_the_owed_notice(self):
        self.prompt()
        self.silent()
        self.queued(self.SESSION)
        self.append(reply("For the session."))
        self.assertTrue(self.words())
        self.assertEqual((self.answered(), self.told()), ("answer", 1))

    def test_a_notice_mark_without_an_opening_is_removed(self):
        self.silent(str(uuid.uuid4()))
        self.words()
        self.assertEqual(list(self.state.glob("*.unheard")), [])

    def test_only_an_opening_that_holds_nothing_is_given_up_after_a_day(self):
        late = 1001 + forwarder.OPENING_TTL_SECONDS
        self.assertIsNone(self.words(now=late - 1))
        self.assertIsNotNone(self.record())
        self.words(now=late)
        self.assertIsNotNone(self.record())  # Its turn still runs.
        (self.state / "turn-active").unlink()
        self.words(now=late)
        self.assertIsNone(self.record())
        turn = self.open()
        self.prompt(turn)
        self.append(self.calls_tool("\n".join(f"line {index} " + "x" * 90 for index in range(120))))
        self.answers = ["ok", (False, {}), (False, {})]
        for _ in range(2):
            self.assertIs(self.words(now=late), False)
        self.assertEqual(self.record(turn)["done"], 1)
        self.assertTrue(self.words(now=2 * late))  # The rest, under its own sources.
        self.assertEqual(len(self.held), len({source for source, _, _ in self.offers}))
        self.assertGreater(len(self.held), 2)

    def test_rows_larger_than_a_pass_never_stop_the_search(self):
        big = "x" * 9_000_000
        self.prompt()
        self.append({"type": "user", "uuid": "big", "message": {"content": [{"type": "tool_result", "content": big}]}})
        self.queued(self.SESSION + big)
        self.append(self.calls_tool("For the session."), reply("The answer."))
        self.assertTrue(self.words())
        self.assertEqual((self.record()["audience"], self.answered()), ("withheld", "answer"))
        (self.state / "turn-active").unlink()
        gateway = Gateway()
        for _ in range(4):
            self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["The answer."])

    def test_a_row_still_being_written_is_left_for_later(self):
        self.prompt()
        line = json.dumps(self.calls_tool("Entendí."))
        with self.transcript.open("a") as stream:
            stream.write(line[:40])
        self.assertIsNone(self.words())
        with self.transcript.open("a") as stream:
            stream.write(line[40:] + "\n")
        self.assertTrue(self.words())
        self.assertEqual(list(self.held.values()), ["Entendí."])

    def test_the_wait_between_passes_looks_for_words_often_and_backs_off_on_refusals(self):
        for left, naps in ((None, 7), (True, 7), (False, 1)):
            clock, slept = [0.0], []

            def sleep(seconds):
                slept.append(seconds)
                clock[0] += seconds
            forwarder.wait_posting_first_words(2, self.state, "100", "7", "gw", "cfg", step=lambda *_: left,
                                               clock=lambda: clock[0], sleep=sleep)
            self.assertEqual((round(sum(slept), 6), len(slept)), (2, naps))


class FakeConsole:
    """A console that loops on a native goal until it is interrupted and cleared."""

    def __init__(self, transcript):
        self.transcript = transcript
        self.busy = True
        self.keys = []

    def server_alive(self):
        return True

    def working(self):
        return self.busy

    def key(self, name):
        self.keys.append(name)
        if name == "Escape":
            self.busy = False

    def command(self, text):
        self.keys.append(text)
        if text == "/goal clear" and not self.busy:
            with self.transcript.open("a") as stream:
                stream.write(json.dumps({"type": "attachment", "uuid": str(uuid.uuid4()),
                                         "attachment": {"type": "goal_status", "sentinel": True,
                                                        "met": True, "condition": "roadmap"}}) + "\n")


class LoopStop(unittest.TestCase):
    setUp, tearDown, append, step, saved = (Forwarder.setUp, Forwarder.tearDown, Forwarder.append,
                                            Forwarder.step, Forwarder.saved)

    def test_the_interrupt_comes_before_the_goal_clear_and_the_transcript_confirms_it(self):
        console = FakeConsole(self.transcript)
        phase = forwarder.stop_native_goal(self.state, console=console, sleep=lambda _: None)
        self.assertEqual(phase, "cleared")
        self.assertEqual(console.keys, ["Escape", "/goal clear"])

    def test_a_held_writer_lock_or_a_typed_prompt_means_nothing_is_typed(self):
        import fcntl
        import os
        console = FakeConsole(self.transcript)
        fd = os.open(self.state / "writer.lock", os.O_CREAT | os.O_RDWR, 0o600)
        with os.fdopen(fd, "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            self.assertEqual(forwarder.stop_native_goal(self.state, console=console), "busy")
        self.assertEqual(console.keys, [])

        class TypedMeanwhile(FakeConsole):
            def working(inner):
                # Someone types while Claude is still working.
                if not inner.keys:
                    self.append({"type": "user", "message": {"content": "esperá, sigo yo"}})
                return inner.busy

        typed = TypedMeanwhile(self.transcript)
        self.assertEqual(forwarder.stop_native_goal(self.state, console=typed, sleep=lambda _: None), "busy")
        self.assertEqual(typed.keys, [], "No Escape after a person typed")

    def test_the_writer_lock_is_free_while_waiting(self):
        import fcntl
        import os
        state = self.state
        seen = []

        class Probe(FakeConsole):
            def working(inner):
                fd = os.open(state / "writer.lock", os.O_CREAT | os.O_RDWR, 0o600)
                with os.fdopen(fd, "a") as probe:
                    try:
                        fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        seen.append("free")
                    except BlockingIOError:
                        seen.append("held")
                return inner.busy

        console = Probe(self.transcript)
        self.assertEqual(forwarder.stop_native_goal(self.state, console=console, sleep=lambda _: None), "cleared")
        self.assertEqual(console.keys, ["Escape", "/goal clear"])
        self.assertTrue(seen and set(seen) == {"free"}, seen)

    def test_the_reply_time_part_owner_and_typed_prompts_reach_gateway(self):
        gateway = Gateway()
        self.append({"type": "user", "message": {"content": "hola"}},
                    dict(reply("first answer"), timestamp="2026-12-08T14:00:05.000Z"))
        self.assertTrue(self.step(gateway))
        self.append(dict(reply("\n".join("y" * 90 for _ in range(60))), timestamp="2026-12-08T14:00:09.000Z"))
        self.assertTrue(self.step(gateway))
        first_at = int(forwarder.produced_at({"timestamp": "2026-12-08T14:00:05.000Z"}))
        self.assertEqual(gateway.metas[0], f"at={first_at},first={gateway.calls[0]},prompt=1")
        later = gateway.metas[1:]
        self.assertGreater(len(later), 1)
        self.assertTrue(all(meta == later[0] and "prompt" not in meta for meta in later), later)
        self.assertIn(f"first={gateway.calls[1]}", later[0])

    def test_a_gateway_turn_owns_the_console(self):
        (self.state / "turn-active").write_text("x")
        console = FakeConsole(self.transcript)
        self.assertEqual(forwarder.stop_native_goal(self.state, console=console), "busy")
        self.assertEqual(console.keys, [])

    def test_a_suppressed_repeat_is_accepted_and_stops_the_loop_once_per_episode(self):
        trip = str(uuid.uuid4())
        stops, reports = [], []
        original = (forwarder.stop_native_goal, forwarder.report_stop)
        forwarder.stop_native_goal = lambda state: stops.append(state) or "cleared"
        forwarder.report_stop = lambda *args: reports.append(args[-2:])
        try:
            calls = []

            def gateway(gateway, config, chat, thread, source, text, meta=""):
                calls.append(text)
                if len(calls) < 3:
                    return True, {"queued": True}
                return True, {"queued": False, "suppressed": True, "loop_stop": {"trip": trip}}

            for _ in range(5):
                self.append(reply("Sigo esperando tu mensaje."))
            self.assertTrue(self.step(gateway))
        finally:
            forwarder.stop_native_goal, forwarder.report_stop = original
        self.assertEqual(len(calls), 5, "Every reply was offered; Gateway retained the repeats")
        self.assertEqual(len(stops), 1, "One native stop for the episode")
        self.assertEqual(reports, [(trip, "cleared")])
        self.assertIsNone(self.saved()["pending"])

    def test_an_unconfirmed_stop_is_retried_a_bounded_number_of_times(self):
        trip = str(uuid.uuid4())
        attempts = []
        for _ in range(forwarder.LOOP_STOP_ATTEMPTS + 2):
            forwarder.handle_loop_stop(self.state, {"loop_stop": {"trip": trip}}, "100", "7", "gw", "cfg",
                                       stopper=lambda state: attempts.append(1) or "uncertain",
                                       reporter=lambda *args: None)
        self.assertEqual(len(attempts), forwarder.LOOP_STOP_ATTEMPTS)
        self.assertIsNone(forwarder.handle_loop_stop(self.state, {"queued": True}, "100", "7", "gw", "cfg"))


hook_spec = importlib.util.spec_from_file_location("console_hook", Path(__file__).with_name("console-hook.py"))
hook = importlib.util.module_from_spec(hook_spec)
hook_spec.loader.exec_module(hook)


def timed(kind, second, text="x", **extra):
    stamp = f"2026-12-08T14:{second // 60:02d}:{second % 60:02d}.000Z"
    if kind == "human":
        return {"type": "user", "timestamp": stamp, "message": {"content": text}}
    if kind == "meta":
        return {"type": "user", "isMeta": True, "timestamp": stamp, "message": {"content": "Stop hook feedback"}}
    return dict(reply(text), timestamp=stamp, **extra)


class VelocityHook(unittest.TestCase):
    def test_fast_automatic_continuations_are_refused_after_the_limit(self):
        rows = [timed("human", 0, "Seguí con el roadmap")]
        for index in range(hook.VELOCITY_CONTINUATIONS + 1):
            rows += [timed("reply", 10 + 4 * index, "Sigo esperando tu mensaje."), timed("meta", 11 + 4 * index)]
        self.assertEqual(hook.fast_continuations(rows), hook.VELOCITY_CONTINUATIONS)
        rows.append(timed("reply", 40, "Sigo esperando tu mensaje."))
        self.assertGreater(hook.fast_continuations(rows), hook.VELOCITY_CONTINUATIONS)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "t.jsonl"
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            answer = hook.decide({"hook_event_name": "Stop", "transcript_path": str(path)})
            self.assertEqual(answer["continue"], False)
            self.assertIsNone(hook.decide({"hook_event_name": "UserPromptSubmit", "transcript_path": str(path)}))

    def test_slow_work_and_human_prompts_are_never_refused(self):
        slow = [timed("reply", 30 * index) for index in range(12)]
        self.assertEqual(hook.fast_continuations(slow), 0)
        chatty = []
        for index in range(12):
            chatty += [timed("human", 4 * index), timed("reply", 4 * index + 2)]
        self.assertEqual(hook.fast_continuations(chatty), 0)
        self.assertIsNone(hook.decide({"hook_event_name": "Stop", "transcript_path": "/nonexistent"}))

class GoalRearm(unittest.TestCase):
    setUp, tearDown = Forwarder.setUp, Forwarder.tearDown
    append = Forwarder.append

    class Idle:
        def __init__(self, idle=True):
            self.idle = idle

        def screen(self):
            rule = "─" * 20
            return f"{rule}\n\u276f \n{rule}\n  " + ("footer" if self.idle else "esc to interrupt")

    def request(self, **extra):
        self.transcript.write_text("")
        self.append({"type": "attachment", "uuid": "g1",
                     "attachment": {"type": "goal_status", "sentinel": True, "met": False,
                                    "condition": "ship it"}})
        (self.state / forwarder.REARM).write_text(json.dumps(
            dict({"operation": "op", "condition": "ship it", "goalId": "g1", "at": 1000,
                  "offset": self.transcript.stat().st_size}, **extra)))

    def test_a_pending_rearm_cannot_override_a_pause_or_a_later_human_original(self):
        def unexpected(*args):
            self.fail("a superseded rearm reached Gateway")
        self.request()
        hold = self.state / "own-goal.json"
        hold.write_text(json.dumps({"action": "pause", "goalId": "g1", "operation": "pause",
                                    "offset": self.transcript.stat().st_size}))
        self.assertIsNone(forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                                               call=unexpected, now=1001))
        self.assertFalse((self.state / forwarder.REARM).exists())
        self.assertTrue(hold.exists())
        hold.unlink()
        self.request()
        self.append({"type": "user", "message": {"content": "A newer human original"}})
        self.assertIsNone(forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                                               call=unexpected, now=1001))
        self.assertFalse((self.state / forwarder.REARM).exists())
        self.request()
        self.append({"type": "attachment", "uuid": "replacement",
                     "attachment": {"type": "goal_status", "sentinel": True, "met": False,
                                    "condition": "ship it"}})
        self.assertIsNone(forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                                               call=unexpected, now=1001))
        self.assertFalse((self.state / forwarder.REARM).exists())

    def test_a_queued_human_prompt_supersedes_a_rearm_and_an_attributed_one_does_not(self):
        for text, calls in (("[Gateway original h]\nPará.", 0),
                            ("[Gateway original s]\n[attributed session context]\nResult", 1),
                            ("<task-notification>done</task-notification>", 1)):
            self.request()
            self.append({"type": "attachment", "attachment": {"type": "queued_command", "prompt": text}})
            asked = []
            forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                                 call=lambda *a: asked.append(a) or {"rearmed": True}, now=1001)
            self.assertEqual(len(asked), calls, text)
            self.assertFalse((self.state / forwarder.REARM).exists())

    def test_a_draft_below_an_empty_first_line_holds_the_console(self):
        rule = "─" * 20
        self.assertFalse(forwarder.idle_with_empty_composer(f"{rule}\n❯ \n  second line\n{rule}\n"))
        self.assertTrue(forwarder.idle_with_empty_composer(f"{rule}\n❯ \n{rule}\n  4 background agents"))
        # A draft can end with the glyph, and an unclear screen is not an empty composer.
        for screen in (f"{rule}\n❯ first line\n  second ❯\n{rule}\n  footer", "❯ ", f"❯ \n{rule}\n  footer", "",
                       f"{rule}\n❯ \n{rule}\n  esc to interrupt"):
            self.assertFalse(forwarder.idle_with_empty_composer(screen), screen)

    def test_a_pending_rearm_does_not_wait_for_background_work(self):
        self.request()
        console = self.Idle()
        console.screen = lambda: "─" * 20 + "\n❯\n" + "─" * 20 + "\n4 background agents"
        self.assertEqual(forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=console,
                                              call=lambda *a: {"rearmed": True}, now=1001), {"rearmed": True})
        self.assertFalse((self.state / forwarder.REARM).exists())

    def test_an_idle_console_asks_gateway_once_to_rearm_the_same_goal(self):
        self.request()
        calls = []

        def call(gateway, config, chat, thread, request):
            calls.append((chat, thread, request["condition"], request["goalId"], request["offset"]))
            return {"rearmed": True, "instruction": "i1"}
        reply = forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(), call=call, now=1001)
        self.assertEqual(reply["rearmed"], True)
        self.assertEqual(calls, [("100", "7", "ship it", "g1", self.transcript.stat().st_size)])
        self.assertFalse((self.state / forwarder.REARM).exists())
        self.assertIsNone(forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                                               call=call, now=1002))
        self.assertEqual(len(calls), 1)

    def test_a_gateway_turn_or_a_busy_console_waits_and_an_unreachable_gateway_is_retried_bounded(self):
        calls = []

        def unreachable(*args):
            calls.append(args)
            return None
        self.request()
        (self.state / "turn-active").write_text("x")
        forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(), call=unreachable, now=1001)
        (self.state / "turn-active").unlink()
        forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(False), call=unreachable, now=1001)
        self.assertEqual(calls, [])
        for attempt in range(forwarder.REARM_ATTEMPTS + 1):
            forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(), call=unreachable,
                                 now=1001 + attempt * forwarder.REARM_RETRY_SECONDS)
        self.assertEqual(len(calls), forwarder.REARM_ATTEMPTS)
        self.assertFalse((self.state / forwarder.REARM).exists())

    def test_an_expired_request_is_dropped(self):
        self.request()
        forwarder.rearm_step(self.state, "100", "7", "gw", "cfg", console=self.Idle(),
                             call=lambda *a: self.fail("called"), now=1000 + forwarder.REARM_EXPIRY_SECONDS + 1)
        self.assertFalse((self.state / forwarder.REARM).exists())


if __name__ == "__main__":
    unittest.main()
