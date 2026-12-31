#!/usr/bin/env python3
"""Checks of the adapter kit's exclusivity and journal (review M3-4), on
the production adapters driven directly over the contract:

K1  A second worker opening a native session that a live worker owns waits
    for it before it takes the bridge socket: the harness's hooks keep
    reaching the owner, and the second worker opens once the owner leaves.
K2  A journal that cannot be written before the prompt is sent leaves zero
    exposures: the turn is refused before work and the harness never saw it.
    The same for a granted goal continuation (review M3 r2, point 2).
K3  A native goal state Codex has not confirmed (answer delayed, or refused
    once) is never reported as synced and grants no continuation until Codex
    confirms it (review M3 r2, point 4).
K4  A long ACP answer arrives whole with no status; one the agent stopped early
    (max_tokens, max_turn_requests, refusal), with text or with none, keeps
    its authored parts as they are and tells the core why beside them (#1637).
K5  A steer that reaches Codex after its turn ended is declined and the turn
    still reports its outcome; so does one sent after that end, before the
    first is answered (J4 codex -> claude lost the outcome this way).
K6  Codex took one of two identical corrections (it answers and echoes that
    one, in either order) and refused the other: one is incorporated, the
    other declined. After a restart, a correction identical to the turn's own
    prompt that had no answer is not confirmed.
K7  Codex accepts a steer after it reported the turn's end: that end is the
    turn's outcome, once, whatever the order of the answers and of the idle
    status, and the goal is asked about after it.
K8  Codex's answer to an earlier turn/start, late, does not touch the next turn.
K9  One owner's list of MCP servers (#1630) reaches Codex: a listed server is
    started by the harness with its secret and only its allowed tools, which
    run without an approval; one that fails custody, lacks its secret or its
    program, or is for another harness is not there (so is a DMK binding of
    another harness's body), the reason is reported by name, the turn runs,
    and the secret is in no file, output or command line.
    A server gets none of the harness's environment, one that repeats its secret
    in its errors and diagnostics does not expose it, and a reference to a pipe
    nobody writes to holds no turn. Every profile but Codex's, Antigravity's
    (K31), Muse's (K41) and Claude's (K72) refuses to start with a list, even an empty one, the entry's check
    included.
K10 A malformed list, or one that takes the controller's name, refuses the
    start of the adapter and of the production entry, with the reason and
    without any value of the list.
K11 The production entry reports the servers left out in its health.
K12 With an owner's list, even an empty one, Codex starts no MCP server of its
    profile, its project or its plugins: at start, resume and workspace change.
    Without a list they start as before.
K12b A server of the owner's list that Codex leaves out (its own configuration
    defines the same name) takes with it what the body is told of it: the DMK
    recall server its embodiment label, the curation server its DMK write
    line; at start and when a later start of the same session (a workspace
    change, a revival) gets another offer. Each turn's head names the label
    of the process it is sent to.
K73b A later start of the same Claude session (another seat of the pool)
    whose offer no longer gives the DMK recall and curation servers is not
    told the embodiment label nor the DMK write line: neither in its standing
    text nor in the head of the turn sent again to it (the turn is composed
    at each send; its inputs, time and picture stay). A turn the core sends
    again after a refusal, and a goal continuation in a new process, are told
    from the offer of the process they reach.
K13 A topic gets its own Home grant and never another topic's.
K14 While one silent tool runs, each adapter keeps telling the core that the
    turn is at work; a turn silent without a tool is not vouched for (#1680).
K15 An interrupted turn's outcome carries what it had written. What its
    background work writes later reaches the core under one id with the turn
    that started it, also when the core was away at that moment (#1680).
K16 Claude streams a message's end before the message itself, after a
    subagent's own message and end: the answer and the background report are
    each published once, the report with the turn that started it (#1680).
K17 A person's message has no words and the agent can only be steered: the
    words are asked for once, and while one long tool runs the core is told
    after the wait, once; for a module's message neither happens (#1687).
K18 A Codex that runs no hook of ours is steered instead: it speaks, works
    on, and nothing is refused (#1687).
K20 A thread still held by the app-server of a worker that died is waited for
    (Codex: "already has an active writer"); any other refusal fails the open.
K21 The worker whose core died keeps its turn. A frozen one keeps
    the session too, until somebody ends it, which is said with its interrupt or without; one that
    still has a core is never ended, whatever the next asks.
K22 A harness that outlives its killed worker is ended before the next worker
    opens; so is a turn that the new core does not know.
K23 Codex's requests to approve a command or a file change are declined.
K24 While no core hears it, nobody can read the first words: a turn that its
    worker keeps is refused no tool for them, none waits, and it is not steered.
K25 A turn's outcome that the journal cannot take stays with its worker, also
    when its core is gone: the answer is recovered once the disk writes again.
    Where it never does, the interrupt of that very turn still ends that worker,
    which says what is lost; the interrupt of another turn does not, nor a core
    that waits for none, nor the silence of the worker: whoever waits is told who
    has the session, and what is known of it.
K26 Antigravity gets the standing identity at system rank at every start, resume
    and workspace change, never in a prompt; one that cannot take it there is
    not opened (#1629).
K27 The model and the effort chosen for Antigravity are selected at start,
    resume and restart; a choice it does not apply opens nothing (#1629).
K28 What comes while a prompt is open is its answer, unless another asker has
    work left in the session: a daemon, or what a turn that did not end in order
    left running. Then it is kept. All of that ends with the agent's process.
    What Antigravity does with no prompt open is published once, with the one
    turn that can have started it, or with none. A prompt committed meanwhile
    waits for its end, also when the core died meanwhile, and an interrupt takes
    that prompt back; text cut by the end of the adapter is kept. Goose is as
    before (#1629).
K29 Antigravity's quota refusal is told with its reset, from the refusal or from
    `agy usage`; after any activity, or with another error, nothing is sent
    again by itself (#1629).
K85 With the owner's accounts Antigravity runs a turn on the first one with quota.
    One that refuses it before any activity hands it, with its images, to the
    next in the same session; after activity nothing runs again and the next
    turn changes. With none left it is refused with the earliest reset. Work in
    the background is not cut. An account that could go on with bought credits or
    an API key never runs, also when that changes while it is being taken.
    What is known of an account is of one model. Only the agent's HOME changes
    (#1691).
K86 What Antigravity wrote in a model step reaches the person when the step
    ends, while the turn still waits on its work (#1749).
K87 A correction for Antigravity while it works is declined at once and
    runs as the next turn: agy gives nothing that tells its takeover apart
    from an empty end of its own. The running turn keeps its answer, its
    words sent before published once (#1758 review).
K30 The images of a message reach Antigravity; one that is not at hand refuses
    the turn before work (#1629).
K31 With an owner's list Antigravity gets the servers of it, and permission for
    their tools only, whether it calls them by name or through call_mcp_tool;
    where it would start servers of its own it is not started (#1629, #1620).
    It keeps agy's default customizations unless `customizations=none`.
K40 Muse gets the standing identity at system rank at every start, resume and
    workspace change, never in a prompt, and a turn whose log does not show it
    is uncertain. Without the subscription account no prompt is sent (#1631).
K41 With an owner's list Muse gets the servers of it and no others: where it
    would start servers of its own it is not started, and one it runs anyway
    ends it (#1631, #1630).
K42 Muse's quota refusal is told with its reset only where its log proves that
    nothing ran; any other failure, and a quota after work, is never sent again
    by itself (#1631).
K43 With lean-resume-tokens, a Muse session that reached them is left as history
    and the next turn goes on in a new one, with the checkpoint, the goal and
    the last exchanges, also after a restart; below them, for a command, and
    without the option it is resumed (#1631).
K44 The images of a message reach Muse and its workspace, where its tools take
    them by their path; one that is not at hand refuses the turn (#1631).
K45 What Muse does with no prompt open is published once, with the turn that
    started it. A prompt committed meanwhile waits in Muse's queue, and an
    interrupt takes it back (#1631).
K46 A Muse session that another process still holds is waited for; what Muse
    asks of a person is denied (#1631).
K47 A Muse session that never had a turn opens again and moves, though Muse
    itself does not find it any more; one that had a turn and is lost does not
    open (#1631).
K48 A prompt taken back from Muse's queue is reported stopped when the turn Muse
    ran meanwhile is over; one that does not stop ends with its process (#1631).
K49 A lean resume waits while work in the background, or a schedule, can still
    report. Its account of the topic goes with each prompt until one runs (#1631).
K50 A session that may have had a prompt is never replaced, and where the file
    that names the session in use is damaged nothing opens. A prompt whose
    session cannot be written down as used is not sent (#1631).
K51 While another asker has work in the background of Muse, or after a schedule
    fires in it, the text of a prompt is kept and not taken for its answer.
    That work ends with its process; what Muse still tells of it goes to nobody
    (#1631).
K52 Without the subscription account no Muse session opens, starts or moves:
    what is left in one can run before any prompt (#1631).
K54 The owner's standing identity reaches the harness whole, and the adapter
    attests the name. A revision that is not valid fences no session: the last
    valid one is served and the health says why; no notice (#1605).
    A resumed Codex thread is told the new text once; Codex itself goes on with
    the instructions the thread began with.
K59 What the core sent to a worker that died before it read it never reached the
    harness: the next worker says which attempts may have, so the core serves the
    others instead of telling them as cut.
K60 The 3D package a Muse turn saved goes out with its outcome, each file as it
    was and once, though the workspace is gone or another process recovers the
    turn (#1555).
K61 A package that no outcome can carry is told, with its place: one of Muse's
    own turn, or of a turn that was stopped. One of this turn goes out with it
    while another's work runs. One that changed is declared with the content it
    was to have, so the core refuses it.
K62 A message with a picture is not steered into a running turn, where the
    picture would be lost: it is declined and the next turn takes it (#1554).
K63 A harness gets of a Telegram message only what it declares: Antigravity
    sees the picture and gets the words of a clip; the clip, a song and the
    pictures it is not shown are kept in the workspace's incoming/ and named in
    their message, and nobody is asked to write the song down (#1554, #1844).
K64 Claude gets where a voice message, a longer one and a song are, beside the
    words of the first, also in a running turn. A file that is gone refuses the
    turn before work (#1538, #1554).
K65 Claude is shown the pictures of a message, also of one steered into a turn:
    as image blocks in both stream profiles, up to 4 MiB; a larger one, one of
    another type by its path (#1554).
K72 The owner's list reaches Claude, through the Agent SDK or not, as it reaches
    Codex (K9), and the servers of its user and its project never start: at
    start, workspace change and resume, also with an empty list. Each start
    checks the servers again. Where Claude asks for permissions, the listed
    tools are approved and nothing else is.
K73 The owner's servers go with the session to another seat of the pool, and
    the servers of neither seat start.
K74 The owner's plugins reach Claude, a catalog of skills as the old engine's
    plugin, on every seat of the pool: their skills are there, no MCP server of
    theirs starts. A plugin with hooks, and a skill with a link that leads out, are
    left out with the reason. The plugins of the seats never load, with the
    owner's or without. Other profiles, and a relative path, refuse to start.
K75 The production entry reports the owner's plugins in its health.
K66 Codex is shown them as its own local images, in a turn and in a steer; one
    of another type by its path (#1554).
K99 A recording over 20 MB comes through a local Bot API to Codex and Claude on
    the production entry; one the harness is not given as is is kept in the
    workspace's incoming/ and named in its message (#1844, #1830).
K67 A package goes to the turn whose tool gave its job, and to no other, whatever
    becomes of the ledger and whoever asks next: two people's jobs at once, one
    fetched in a later turn, a ledger emptied, replaced or put back. Any other is
    told once with its place, also after a worker died.
K69 A model family is the model of the registry at each start of a turn, also in
    a session that is open; one that the registry does not have is refused, and
    nothing is submitted (#1613). With Antigravity the effort a name carries
    (`gemini-4-neon-low`) holds too, in the agent already running, and one it
    does not offer submits nothing (#1758 review).
K88 While a live Antigravity setter waits for its answer, what the agent sends
    meanwhile (an earlier turn's work reporting in the background) is kept in
    order and published once with its own turn, before the next prompt takes
    the agent over; also when the setter fails or is confirmed again (#1758
    review r5). When the agent dies while the setter waits, its exit comes
    after those reports, once, and the next turn, sent at once or later, and
    with a report of its own, gets only what is its own (#1758 review r6).
K90 A turn asked to stop at rest (contract 1.11) is not stopped before the
    agent took its prompt: Antigravity, which says nothing for a while after
    a prompt, gets its cancel only once it works on it (#1791 review r2).
K91 A daemon Antigravity was allowed to start between two turns, in a turn of
    its own that tells nothing more of it, keeps a later turn from rest: a
    stop at rest does not cut it (#1791 review r5).
K89 A person's correction reaches the running Codex turn (`turn/steer`, joined)
    and is owed its own words: the model's next tool is refused until it writes
    them, also when it completed a message after Codex took the steer and
    before it read it; a module's steer is owed nothing (#1687).
K92 Codex tells the core which correction its model read (`steer_read`), and
    whether its answer came before that read (`unread`), in either order: the
    words and notices of the turn answer a correction only from its read
    (#1795 review r5).
K93 Two corrections to Codex in a row with no words between each have their
    own refusals and their own notice; a late answer of one read before gives
    neither again (#1795 review r5).
K95 Claude and Codex run with their native capabilities; only what conflicts
    with a piece of ours is off: Codex's memories always (DMK), Claude's
    auto-memory when the owner says `auto-memory=off`, and Claude's fast mode,
    billed to extra usage. Codex's sandbox is its own configuration's unless
    the owner gives `sandbox`.
K70 If the power goes once the harness has a prompt or a steer, the journal that
    the disk still has says that it may have been given.
K77 A worker dies after its journal says that the prompt may have been given,
    before it gives it or right after, in a new session and in a used one, on
    every route: the turn is told once as open, is never given again, and later
    ones are served. The seed, and the standing identity where a prompt brings
    it, are in each prompt until the harness took one, and in none after that.
    Claude resumes a session it has a record of, and one whose record was lost
    is refused, not replaced.
K78 What a dead worker's harness left running, 18 side by side or 12 deep, has
    ended before the next worker opens, which itself may open few files.
K79 A damaged journal is no new one: the session does not open, and says why, and
    the file is not touched. Whole again, the session goes on.
K76 The owner's list is read again at each native start: a server or a tool
    taken back is gone, and without a list that can be read nothing of it is
    given. A server too long for a command line is left out, the rest start.
K68 An owner whose record cannot be read is not taken for nobody: the session
    does not open and the record stays, until a boot has ended what it named. A
    harness that cannot be written down gets no work (#1635).
K80 Claude has none of the tools that publish on claude.ai (#1616).
K81 On every route a file goes out with the turn whose answer names it, and only
    so: one, two, one named twice, one that is missing, an answer with nothing
    else. No text or draft shows the line. One that is only written, also by work
    of an earlier turn, or named in a code block, in commentary or in a draft
    that is not the answer, is not sent. A turn that was
    asked to stop sends none, however it ends, and its files are told once.
K82 A goal's continuation sends what it names, and nothing else.
K83 Wherever the worker dies around an outcome, the next one knows of each file:
    sent with the outcome, or told once for a turn that was stopped.
K84 Through the production entry: such a file arrives in the topic after its
    answer, once, also across a restart; a stopped turn's does not, and is told.
K94 A long text of another conversation (a session_request, a consultation)
    reaches a harness that opens files as its first line and the path of a
    private file that holds it whole; a short one, and a person's however
    long, stay inline. A harness that opens no file (Antigravity over ACP)
    gets the whole text, and no file is made (#1802, #1810 review r7).
K96 A compaction of the harness's own context is told to the core with its
    turn, and the continuity block the core gives with the next prompt reaches
    the harness first, framed as the Gateway's record; a prompt without one has
    none (#1802). Where the harness says that it begins, so is the core told.
K100 The adapter reports the models that the harness itself lists, for the entry
    to check a person's choice, and Codex gets the chosen effort.
K101 The report tool, called by the harness, opens something for the person
    and closes it; it stays in /pending when the entry starts again, and what
    they take off is told to the harness once.
K102 A harness that waits after a compaction is given the core's answer whole
    before its model goes on, in as many parts as it takes, tells one compaction
    and says how much it took; with no answer, a Stop or one too long for it, it
    goes on and says why (#1914).
K103 A subagent that compacts is no compaction of its conversation: the core is
    asked for nothing, and the subagent is given nothing (#1914).
K104 Codex may run the hooks of two compactions after the second: the core is told
    of two, not three, and gives back once (#1914).
K105 A session that does not open as nobody is signed in says so, and one that
    does not for anything else does not (agy by ACP's own code, Muse by its
    account). Claude Code and Codex open without a login.
K106 Claude's wake-ups (ScheduleWakeup) end with its process: the next prompt
    of a resumed session brings which, once. Its CronCreate timers come back by
    themselves, and nothing is said of them.
K107 A task ends and the harness's own run reads of it for longer than the core
    waits: the adapter says that it is being read, and that it was only once
    that run completed; one that is cut is not told as read.
K108 A worker that cannot open and has neither the session to itself nor its lock
    says why and ends, with its harness, whatever failed: only one that waits
    for the owner stays without them. One that has the session to itself stays,
    and answers a stop; one that has the lock of a new session stays, and
    refuses what it is given.
K109 Through the production entry, a Stop while the next worker cannot open: it is
    tried again at the core's pace and nothing is called stopped while nobody
    knows; once it can open, the Stop is confirmed and /resume goes on. Where
    that worker has the session to itself, or nothing ran before in it, the Stop
    is confirmed at once.
K110 The subagents of a conversation are given its project, each time one
    starts, and those of a conversation without one are given nothing; a
    harness that gives them nothing asks its session to pass it on (#1784).
K111 A turn that outlives its core is told the truth by its tools: of a call that
    was sent, that it may have been done; of one made later, that it was not, and
    that no other is answered in that turn.
K114 A move that the harness never confirms is said, on every route, and the
    session goes on where it was. Where it cannot open there either, that is said
    too and nothing is served until it can. A worker killed in the middle of one
    loses no history.
K115 After a move, out and back, the turns of every route work in the new
    directory with the history they had.
K116 A move is confirmed by where Codex says that it has the session, and by
    nothing less; one that opens where it was opens as before.
K117 The prompt after a refusal says whose the copy above is, on the harnesses
    that keep one, and nothing on the others or without a refusal.
K118 That prompt says nothing against what the person did: they may have sent an
    earlier message again, or stopped the turn that was then refused.
K113 A worker that has a session is never ended for its silence, nor by the
    interrupt of a turn that it does not have; the next one says who it is.
K119 Antigravity over its SDK sends every file it looked at again in each request:
    once they no longer fit the oldest are left out, the same ones after a restart
    of the worker, and the session goes on. A turn whose request does not fit
    without them is uncertain, and the next one is served. So is one that ends by
    a 400 of the provider, also crossed with a subagent's that did not fit.
K121 What a turn left behind when its core died is told by the first worker that
    somebody hears; a turn stopped after that death left nothing to tell.
K120 Antigravity over its SDK: a run that fails while a task is behind, with its
    connection open, ends no process: the next turn is served and the task's end told.
K97 A goal continuation gives the objective in full on the first one, after a
    compaction and on a new revision, and otherwise only its revision.

usage: [KIT_CHECK=K1] [KIT_PART=1/2] kit_checks.py TARGET_DIR
KIT_PART runs one of so many parts: each check is in exactly one of them.
"""
import concurrent.futures
import contextlib
import ctypes
import fcntl
import hashlib
import http.server
import json
import os
import pathlib
import queue
import re
import resource
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.request

from routes import ALL_ROUTES, FIXTURE, ROUTES, adapter_args, program

sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import own_processes  # noqa: E402
import run_scope  # noqa: E402
from acceptance import gated  # noqa: E402

# Fixtures (tmux servers, native_fixture.py, adapters) run in this run's own
# process group with a per-run TMPDIR; both are gone when the run ends.
run_scope.isolate('kit')

TARGET = sys.argv[1]
BOOT = pathlib.Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def relocated(w, there, what, seen=None):
    """Moved. A harness may say a moment after its turn that it is idle: a move
    asked before that is refused, by what still runs, and is asked again."""
    seen = [] if seen is None else seen
    for _ in range(10):
        start = len(seen)
        w.send({'op': 'relocate', 'workspace': str(there)})
        until, said = time.time() + 60, None
        while time.time() < until and not said:
            w.wait('relocated', 0.2, seen)
            said = next((e for e in seen[start:] if e['event'] in ('relocated', 'relocate_failed')), None)
        assert said and said['workspace'] == str(there), f'{what}: did not move: {seen[start:]!r:.600}'
        if said['event'] == 'relocated':
            return
        assert 'what still runs' in said['reason'], f'{what}: did not move: {said}'
        print(f'{what}: asks again: {said["reason"]}', file=sys.stderr)
    raise AssertionError(f'{what}: never at rest: {said}')


class Worker:
    def __init__(self, route, state, harness, extra=(), stderr=subprocess.DEVNULL, before=None, env=None):
        self.p = subprocess.Popen([program(TARGET, route), '--harness', harness, '--profile', ALL_ROUTES[route][1],
                                   '--state-dir', state, *adapter_args(route, target=TARGET), *extra],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, text=True, env=env or {},
                                  preexec_fn=before)
        self.q = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.p.stdout:
            try:
                self.q.put(json.loads(line))
            except ValueError:
                pass

    def send(self, obj):
        self.p.stdin.write(json.dumps(obj) + '\n')
        self.p.stdin.flush()

    def wait(self, event, timeout, seen=None):
        end = time.time() + timeout
        while time.time() < end:
            try:
                ev = self.q.get(timeout=0.1)
            except queue.Empty:
                continue
            if seen is not None:
                seen.append(ev)
            if ev.get('event') == event:
                return ev
        return None

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(10)
        except Exception:  # noqa: BLE001
            self.p.kill()


def open_req(ws, native=None, conversation='c'):
    return {'op': 'open', 'session': 's~1', 'conversation': conversation, 'workspace': ws, 'identity': 'k@body',
            'native_session': native, 'seed': None, 'config': {'routes': [], 'placeholders': []}, 'recovering': []}


SHORT_FIRST = ('Before you start a long process or tool, first write a short message the person can read while you work: '
               'what you understood and what you will do.')


def own(standing):
    """The owner's part of what a harness is told it is; the rest is the kit's
    (and the rule a profile adds after it, as ACP's short message first)."""
    if standing.endswith(SHORT_FIRST):
        standing = standing[:-len(SHORT_FIRST)].rstrip('\n')
    words, rule = standing.rsplit('\n\n', 1)
    assert rule.endswith('<daimon-file>PATH</daimon-file>'), standing
    # The block of this body the entry's base context brings (kit context.rs),
    # and what every conversation does with its commissions (role.rs).
    words = words.split('\n\n## Commissions: ', 1)[0]
    return words.split('\n\n# This body\n', 1)[0]


def turn(tid, text):
    return [{'op': 'prepare', 'turn': tid, 'inputs': [{'original': 'o-' + tid, 'attempt': 'a-' + tid, 'author': 'human:1',
                                                       'kind': {'kind': 'text'}, 'text': text, 'attachments': []}]},
            {'op': 'commit', 'turn': tid}]


def k1():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k1-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    a = Worker('codex', state, 'codex')
    b = None
    try:
        a.send(open_req(str(ws)))
        opened = a.wait('opened', 30)
        assert opened, 'the first worker did not open'
        native = opened['native_session']
        b = Worker('codex', state, 'codex')
        b.send(open_req(str(ws), native))
        assert b.wait('opened', 2) is None, 'a second worker opened a session another worker owns'
        prepare, commit = turn('t1', 'Hello while a second worker waits')
        a.send(prepare)
        assert a.wait('prepared', 10)
        a.send(commit)
        out = a.wait('outcome', 20)
        assert out and out['result']['result'] == 'completed', f'the owner lost its hooks: {out}'
        a.close()
        assert b.wait('opened', 20), 'the second worker never opened after the owner left'
    finally:
        a.close()
        if b:
            b.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k2():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k2-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        os.chmod(state, stat.S_IRUSR | stat.S_IXUSR)  # nothing can be written there now
        prepare, commit = turn('t1', 'Must never reach the harness')
        w.send(prepare)
        out = w.wait('outcome', 10)
        assert out and out['result']['result'] == 'refused_before_work', f'expected a refusal before work: {out}'
        os.chmod(state, stat.S_IRWXU)
        seen = [h for p in state.glob('native-*.json') for h in json.loads(p.read_text())['history']]
        assert not any('Must never reach the harness' in h['text'] for h in seen), 'the harness saw it'
    finally:
        os.chmod(state, stat.S_IRWXU)
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def goal(revision, objective='Write the report', status='active'):
    return {'op': 'goal_sync', 'goal': {'objective': objective, 'revision': revision, 'status': status}}


def threads_text(state):
    return ' '.join(p.read_text() for p in (state / 'codex-threads').glob('*.json'))


def k2_continuation():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k2c-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        w.send(goal(1))
        assert w.wait('goal_synced', 10), 'goal not synced'
        prepare, commit = turn('t1', 'Work on the report')
        w.send(prepare)
        assert w.wait('prepared', 10)
        w.send(commit)
        assert w.wait('outcome', 20), 'no outcome'
        req = w.wait('continuation_request', 10)
        assert req, 'the adapter did not ask to continue'
        os.chmod(state, stat.S_IRUSR | stat.S_IXUSR)
        w.send({'op': 'continuation', 'request': req['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
        out = w.wait('outcome', 10)
        assert out and out['turn'] == 'tc' and out['result']['result'] == 'refused_before_work', out
        time.sleep(1)
        os.chmod(state, stat.S_IRWXU)
        assert 'Continue working on the goal' not in threads_text(state), 'the harness got the continuation'
    finally:
        os.chmod(state, stat.S_IRWXU)
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k3():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k3-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        # Codex answers the pause late: a turn ending meanwhile asks nothing.
        (state / 'goal-fault.json').write_text(json.dumps({'delay_ms': 2500}))
        w.send(goal(1))
        prepare, commit = turn('t1', 'Work on the report')
        w.send(prepare)
        w.send(commit)
        seen = []
        w.wait('never', 2.0, seen)
        kinds = [e.get('event') for e in seen]
        assert 'goal_synced' not in kinds, f'synced before Codex confirmed: {kinds}'
        assert 'continuation_request' not in kinds, f'a continuation asked for before the pause held: {kinds}'
        assert w.wait('goal_synced', 5), 'never synced after Codex confirmed'
        # Codex refuses once: no sync until a later attempt is confirmed.
        (state / 'goal-fault.json').write_text(json.dumps({'reject': 1}))
        w.send(goal(2, 'Write the other report'))
        seen = []
        w.wait('never', 0.3, seen)
        assert 'goal_synced' not in [e.get('event') for e in seen], 'synced although Codex refused'
        ev = w.wait('goal_synced', 5)
        assert ev and ev['revision'] == 2, f'not synced after the retry: {ev}'
        # Overlapping revisions (review M3 r3, point 1): C is asked while D's
        # answer is late... C's answer arrives at 1.5 s; D, asked right after C,
        # is refused once and its retry answered at about 3.7 s. C's answer
        # must not sync D, and nothing is granted before D's own confirmation.
        (state / 'goal-fault.json').write_text(json.dumps(
            {'delay_by': {'Objective C': 1500, 'Objective D': 3000}, 'reject_by': {'Objective D': 1}}))
        w.send(goal(3, 'Objective C'))
        time.sleep(0.2)
        w.send(goal(4, 'Objective D'))
        prepare, commit = turn('t2', 'More work')
        w.send(prepare)
        w.send(commit)
        start, seen = time.time(), []
        w.wait('never', 3.0, seen)
        early = [e for e in seen if e.get('event') in ('goal_synced', 'continuation_request')]
        assert not early, f'before D was confirmed: {early}'
        ev = w.wait('goal_synced', 5)
        assert ev and ev['revision'] == 4, f'D not synced after its own retry: {ev}'
        assert time.time() - start > 3.3, 'synced before the retry was answered'
        # Reversed completion (review M3 r3, round 4, point 1): E's write is
        # answered late, F (asked after it) would be answered at once. Writes
        # go one at a time, so F is written after E: when both are done the
        # native goal is F, and F is synced only after its own write.
        (state / 'goal-fault.json').write_text(json.dumps({'delay_by': {'Objective E': 2000}}))
        w.send(goal(5, 'Objective E'))
        time.sleep(0.2)
        w.send(goal(6, 'Objective F'))
        start = time.time()
        ev = w.wait('goal_synced', 6)
        assert ev and ev['revision'] == 6, f'F not synced: {ev}'
        assert time.time() - start > 1.5, 'F synced before the earlier write ended'
        time.sleep(2.5)
        native = [json.loads(p.read_text()).get('goal') for p in (state / 'codex-threads').glob('*.json')]
        assert native and all((g or {}).get('objective') == 'Objective F' for g in native), \
            f'a late write restored an older goal: {native}'
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k4():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k4-'))
    ws = root / 'ws'
    ws.mkdir()
    w = Worker('acp-antigravity', str(root / 'state'), 'antigravity')
    long = 'ñandú 🐆 café, ' * 20_000
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        cases = [(reason, empty) for reason in ('end_turn', 'max_tokens', 'max_turn_requests', 'refusal') for empty in ('', ',reply_empty')]
        for n, (reason, empty) in enumerate(cases):
            prepare, commit = turn(f't{n}', f'[fixture:stop_reason={reason}{empty}] {long}END')
            w.send(prepare)
            assert w.wait('prepared', 10)
            w.send(commit)
            out = w.wait('outcome', 30)
            assert out and out['result']['result'] == 'completed', f'{reason}: {str(out)[:300]}'
            parts = [p['text'] for p in out['result']['parts']]
            if empty:
                assert parts == [], f'{reason}: text the agent never wrote: {parts}'
            else:
                assert len(parts) == 1 and f'{long}END' in parts[0], f'{reason}: the answer is not as authored'
            want = None if reason == 'end_turn' else {'reason': reason, 'can_continue': reason != 'refusal'}
            assert out.get('stopped_early') == want, f'{reason}{empty}: {out.get("stopped_early")}'
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def steer(turn_id, attempt, text):
    return {'op': 'steer', 'turn': turn_id, 'input': {'original': 'o-' + attempt, 'attempt': attempt, 'author': 'human:1',
                                                      'kind': {'kind': 'text'}, 'text': text, 'attachments': []}}


def k5():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k5-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        # The fixture ends its turn with the steer unread, and reads (and
        # refuses) it only 1.5 s later.
        prepare, commit = turn('t1', 'Busy [fixture:hold,steer_late,hook_delay=1500]')
        w.send(prepare)
        w.send(commit)
        assert w.wait('accepted', 20), 'the turn did not start'
        w.send(steer('t1', 'late-1', 'A correction'))
        end = time.time() + 10
        while '"status": "completed"' not in threads_text(state) and time.time() < end:
            time.sleep(0.05)
        time.sleep(0.3)
        w.send(steer('t1', 'late-2', 'Another correction'))
        seen = []
        out = w.wait('outcome', 10, seen)
        acks = {e['attempt']: e['ack'] for e in seen if e.get('event') == 'steered'}
        assert acks == {'late-1': 'declined', 'late-2': 'declined'}, f'late steers: {acks}, outcome {out}'
        assert out and out['result']['result'] == 'completed', f'the end of the turn was lost: {out}'
        # The session serves the next turn.
        prepare, commit = turn('t2', 'A correction, again')
        w.send(prepare)
        w.send(commit)
        out = w.wait('outcome', 20)
        assert out and out['turn'] == 't2' and out['result']['result'] == 'completed', out
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def codex_turns(body, extra=()):
    """Runs body(worker, state, workspace) on an open Codex session."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-codex-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex', extra)
    try:
        w.send(open_req(str(ws)))
        opened = w.wait('opened', 30)
        assert opened, 'did not open'
        body(w, state, ws, opened['native_session'])
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def steered_turn(w, tid, order, texts):
    """One turn whose steers Codex handles in `order` (the fixture's
    steer_order); returns their acknowledgements and the single outcome."""
    for r in turn(tid, f'Busy [fixture:hold,steer_order={order}]'):
        w.send(r)
    assert w.wait('accepted', 20), 'the turn did not start'
    for name, text in zip('ab', texts):
        w.send(steer(tid, f'{tid}-{name}', text))
    seen = []
    out = w.wait('outcome', 5, seen)
    acks = {e['attempt'][-1]: e['ack'] for e in seen if e.get('event') == 'steered'}
    assert out and out['turn'] == tid and out['result']['result'] == 'completed', f'{order}: acks {acks}, outcome {out}'
    assert out['result']['parts'][0]['text'].startswith('Reply: human:1: Busy'), out
    return acks, out


SAME = 'The split is 60/40'


def k6():
    def body(w, state, ws, native):
        for n, order in enumerate(('ra+ea+end+xb+idle', 'ea+ra+end+xb+idle')):
            acks, _ = steered_turn(w, f't{n}', order, [SAME, SAME])
            assert acks == {'a': 'incorporated', 'b': 'declined'}, f'{order}: {acks}'

    codex_turns(body)


def k6_restart():
    def body(w, state, ws, native):
        text = SAME + ' [fixture:hold,steer_drop]'
        w.p.stdin.write(''.join(json.dumps(r) + '\n' for r in [*turn('t1', text), steer('t1', 'lost', text)]))
        w.p.stdin.flush()
        assert w.wait('accepted', 20), 'the turn did not start'
        w.close()
        again = Worker('codex', str(state), 'codex')
        try:
            again.send({**open_req(str(ws), native), 'recovering': ['t1']})
            opened = again.wait('opened', 30)
            got = dict(opened['recovered'][0]['attempts'])
            assert got.get('a-t1') == 'incorporated' and 'lost' not in got, f'one native entry confirmed both: {got}'
        finally:
            again.close()
    codex_turns(body)


def k7():
    def body(w, state, ws, native):
        w.send(goal(1))
        assert w.wait('goal_synced', 10), 'the goal was not synced'
        for n, (order, two) in enumerate([('end+idle+ra', False), ('end+ra+idle', False), ('end+idle+ra+ea', False),
                                          ('end+idle+ra+xb', True), ('end+idle+xb+ra', True), ('end+ra+idle+xb', True)]):
            acks, out = steered_turn(w, f't{n}', order, ['First', 'Second'][:1 + two])
            assert acks == {'a': 'incorporated', **({'b': 'declined'} if two else {})}, f'{order}: {acks}'
            assert 'Also incorporated: "human:1: First"' in out['result']['parts'][0]['text'], out
            seen = []
            w.wait('never', 0.5, seen)
            kinds = [e['event'] for e in seen if e['event'] in ('outcome', 'continuation_request')]
            assert kinds == ['continuation_request'], f'{order}: after the outcome {kinds}'
    codex_turns(body)


def k8():
    def body(w, state, ws, native):
        for tid, text in (('t1', 'One [fixture:start_reply_late]'), ('t2', 'Two [fixture:slow=300]'), ('t3', 'Three')):
            for r in turn(tid, text):
                w.send(r)
            out = w.wait('outcome', 10)
            assert out and out['turn'] == tid and out['result']['result'] == 'completed', f'{tid}: {out}'
    codex_turns(body)


TOKEN = 'kit-k9-value-' + os.urandom(8).hex()
MCP_SERVER = str(pathlib.Path(FIXTURE).with_name('mcp_server.py'))


def owner_list(root, servers):
    path = root / 'mcp-list.json'
    path.write_text(json.dumps({'servers': servers}))
    path.chmod(0o600)
    return str(path)


def listed(root):
    token, shared = root / 'token', root / 'shared-binding'
    for p, mode in ((token, 0o600), (shared, 0o644)):
        p.write_text(TOKEN + '\n')
        p.chmod(mode)
    server = {'command': sys.executable, 'args': [MCP_SERVER]}
    pipe = root / 'pipe'
    os.mkfifo(pipe, 0o600)
    return [{'name': 'good', **server, 'env': {'TOKEN': {'file': str(token)}}, 'tools': ['digest'],
             'harnesses': ['claude', 'codex']},
            {'name': 'plain', **server},
            {'name': 'remote', 'url': 'http://127.0.0.1:9/mcp'},
            {'name': 'leaky', 'command': sys.executable, 'args': [MCP_SERVER, '--leak'],
             'env': {'TOKEN': {'file': str(token)}}},
            {'name': 'exposed', **server, 'custody': {'kind': 'private_file', 'path': str(shared)}},
            {'name': 'secretless', **server, 'env': {'TOKEN': {'file': str(root / 'absent')}}},
            {'name': 'stuck', **server, 'env': {'TOKEN': {'file': str(pipe)}}},
            {'name': 'gone', 'command': str(root / 'no-such-program')}]


def k9_refused():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k9r-'))
    try:
        for route in [r for r in ROUTES if r not in ('codex', 'acp-antigravity', 'acp-muse', 'claude-sdk', 'claude-agent-sdk')]:
            for check in ([], ['--check-config']):
                cmd = [program(TARGET, route), '--profile', ROUTES[route][1], '--state-dir', str(root / 'state'),
                       *adapter_args(route), '--mcp-servers', owner_list(root, []), *check]
                r = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
                assert r.returncode == 2 and f'profile {ROUTES[route][1]} takes no MCP server list' in r.stderr, f'{route}: {r}'
        assert not (root / 'state').exists(), 'something started'
    finally:
        shutil.rmtree(root, ignore_errors=True)


def k9():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k9-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    claude_body = {'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'b', 'body_ref': 'claude:host:being',
                   'pools': [{'name': 'main', 'database': '/nonexistent/library.db'}]}
    (root / 'claude-dmk.json').write_text(json.dumps(claude_body))
    (root / 'claude-dmk.json').chmod(0o600)
    # A DMK entry copied from a Claude topic: Codex would read as Claude's body.
    copied = {'name': 'copied', 'command': sys.executable, 'args': [MCP_SERVER],
              'custody': {'kind': 'dmk_recall', 'binding': str(root / 'claude-dmk.json'), 'being_ref': 'b',
                          'body_ref': 'claude:host:being'}}
    servers = [*listed(root), {'name': 'elsewhere', 'command': sys.executable, 'args': [MCP_SERVER], 'harnesses': ['claude']},
               copied]
    with open(root / 'stderr', 'w') as err:
        w = Worker('codex', str(state), 'codex', ['--env', 'HARNESS_ONLY=1', '--env', 'HOME=/nonexistent',
                                                  '--mcp-servers', owner_list(root, servers)], err)
    try:
        seen = []
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30, seen), 'did not open'
        for r in turn('t1', 'Hello'):
            w.send(r)
        out = w.wait('outcome', 20, seen)
        assert out and out['result']['result'] == 'completed', f'the turn did not run: {out}'
        used = json.loads((state / 'mcp-used.json').read_text())
        assert set(used) == {'daimon', 'good', 'plain', 'leaky', 'remote'}, f'the harness got {sorted(used)}'
        good = used['good']
        assert good['digest']['result']['content'][0]['text'] == hashlib.sha256(TOKEN.encode()).hexdigest(), good
        assert good['tools'] == ['digest'] and 'error' in good['other'], f'a tool outside the list: {good}'
        # Only the owner's selection is approved: not the controller, nor a tool left out.
        assert good['runs'] == ['digest'] and used['plain']['runs'] == ['digest', 'other'], (good, used['plain'])
        assert used['remote']['default_tools_approval_mode'] == 'approve' and 'approval' not in json.dumps(used['daimon']), used
        assert used['plain']['tools'] == ['digest', 'other'], used['plain']
        names = set(used['plain']['other']['result']['content'][0]['text'].split()) - {'LC_CTYPE'}  # Python's own
        assert names == {'HOME', 'PATH'}, f'the server got {sorted(names)}'
        assert 'cannot log in with [redacted]' in json.dumps(used['leaky']['digest']['error']), used['leaky']
        report = json.loads((state / 'mcp-servers.json').read_text())
        assert report['harness'] == 'codex', report
        got = {s['name']: (s['state'], s.get('reason', '')) for s in report['servers']}
        assert got['good'][0] == got['plain'][0] == 'configured' and got['elsewhere'][0] == 'not_selected', got
        for name, reason in (('exposed', 'custody'), ('secretless', 'env'), ('stuck', 'env'), ('gone', 'command'),
                             ('copied', 'body of another harness')):
            assert got[name][0] == 'left_out' and reason in got[name][1], f'{name}: {got[name]}'
        assert str(root) not in json.dumps(report), f'a reason repeats a path: {got}'
        kept = [p for p, text in file_texts([*state.rglob('*'), root / 'stderr']) if TOKEN in text]
        assert not kept and TOKEN not in json.dumps(seen), f'the secret was written: {kept}'
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def file_texts(paths):
    """What each of these files has. A live harness replaces its files: one that
    is gone between the listing and the read is skipped, and only that."""
    for p in paths:
        try:
            if p.is_file():
                yield p, p.read_text(errors='replace')
        except FileNotFoundError:
            pass


def claude_own(root, *places):
    """MCP servers Claude would start by itself; returns what their start marks."""
    mark = root / 'mark'
    own = {'mcpServers': {'own': {'command': sys.executable, 'args': [MCP_SERVER], 'env': {'MARK': str(mark)}}}}
    for place in places:
        place.parent.mkdir(exist_ok=True)
        place.write_text(json.dumps(own))
    return mark


def k72():
    for route in ('claude-sdk', 'claude-agent-sdk'):
        for given in (True, False):
            root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k72-'))
            state, ws, other = root / 'state', root / 'ws', root / 'other'
            mark = claude_own(root, state / '.claude.json', ws / '.mcp.json', other / '.mcp.json')
            servers = [*listed(root), {'name': 'elsewhere', 'command': sys.executable, 'args': [MCP_SERVER], 'harnesses': ['codex']}]
            extra = ['--mcp-servers', owner_list(root, servers if given else []), '--option', 'permission-mode=default',
                     '--env', 'HOME=/nonexistent']
            seen = []

            def started(what, tid, secret=True):
                runs(w, tid)
                used = json.loads((state / 'mcp-used.json').read_text())
                (state / 'mcp-used.json').unlink()
                names = {'daimon', *(('plain', 'remote') if given else ()), *(('good', 'leaky') if given and secret else ())}
                assert set(used) == names and not mark.exists(), f'{route}, {what}: Claude got {sorted(used)}, own started: {mark.exists()}'
                assert used['daimon']['runs'] is False, f'the controller was approved: {used["daimon"]}'
                assert states(state).get('good') == (('configured' if secret else 'left_out') if given else None), states(state)
                return used
            with open(root / 'stderr', 'w') as err:
                w = Worker(route, str(state), 'claude', extra, err)
                try:
                    w.send(open_req(str(ws)))
                    opened = w.wait('opened', 30, seen)
                    assert opened, f'{route}: did not open'
                    used = started('start', 't1')
                    if given:
                        digest = hashlib.sha256(TOKEN.encode()).hexdigest()
                        assert used['good']['digest']['result']['content'][0]['text'] == digest, used['good']
                        assert used['good']['tools'] == ['digest'] and 'error' in used['good']['other'], used['good']
                        # Claude asks for permissions here: only the owner's selection is approved.
                        assert used['good']['runs'] == ['digest'] and used['plain']['runs'] == ['digest', 'other'], used
                        assert used['remote']['runs'] and used['remote']['type'] == 'http', used['remote']
                        assert 'cannot log in with [redacted]' in json.dumps(used['leaky']['digest']['error']), used['leaky']
                        got = states(state)
                        assert got['elsewhere'] == 'not_selected' and {n for n, s in got.items() if s == 'left_out'} == {
                            'exposed', 'secretless', 'stuck', 'gone'}, got
                    kept = [p for p, text in file_texts([*state.rglob('*'), root / 'stderr']) if TOKEN in text]
                    assert not kept and TOKEN not in json.dumps(seen), f'the secret was written: {kept}'
                    # The secret goes away: the next start leaves its servers out.
                    (root / 'token').rename(root / 'taken')
                    relocated(w, other, 'after a turn')
                    started('workspace change', 't2', secret=False)
                    (root / 'taken').rename(root / 'token')
                    w.close()
                    w = Worker(route, str(state), 'claude', extra, err)
                    w.send(open_req(str(other), opened['native_session']))
                    assert w.wait('opened', 30), 'did not resume'
                    started('resume', 't3')
                finally:
                    w.close()
                    shutil.rmtree(root, ignore_errors=True)


def k73():
    from pool_checks import Pool, texts
    for route in ('claude-sdk', 'claude-agent-sdk'):
        p = Pool(TARGET, route, seats=('s1', 's2'))
        try:
            mark = claude_own(p.root, *(p.seat(s) / '.claude.json' for s in ('s1', 's2')))
            w = p.worker(extra=['--mcp-servers', owner_list(p.root, listed(p.root))])
            native = w.opened()

            def given(what, more=('good', 'leaky')):
                used = json.loads((w.state / 'mcp-used.json').read_text())
                (w.state / 'mcp-used.json').unlink()
                assert set(used) == {'daimon', 'plain', 'remote', *more}, f'{route}, {what}: Claude got {sorted(used)}'
                assert not mark.exists(), f'{route}, {what}: a seat\'s own server started'
                assert states(w.state).get('good') == ('configured' if more else None), states(w.state)
            texts(w.run('t1', 'First'))
            origin = p.pin(native)
            given('first seat')
            (w.state / 'mcp-servers.json').unlink()
            # The owner takes two servers back: the next seat does not get them.
            owner_list(p.root, [{'name': 'plain', 'command': sys.executable, 'args': [MCP_SERVER]},
                                {'name': 'remote', 'url': 'http://127.0.0.1:9/mcp'}])
            p.limit(origin, 600)
            assert texts(w.run('t2', 'Second [fixture:reply=Served]')) == ['Served'] and p.pin(native) != origin, 'it did not move'
            given('second seat', ())
        finally:
            p.done()


def k73b():
    from pool_checks import Pool, texts, turn as pool_turn
    from claude_checks import goal
    label, write, none = 'embodiment label is being.claude@host', 'dmk_remember', 'cannot write memory'
    picture = hashlib.sha256(b'a picture').hexdigest()
    for route in ('claude-sdk', 'claude-agent-sdk'):
        p = Pool(TARGET, route, seats=('s1', 's2', 's3'))
        try:
            (p.root / picture).write_bytes(b'a picture')
            binding = p.root / 'dmk.json'
            binding.write_text(json.dumps({'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'b',
                                           'body_ref': 'claude:host:being', 'pools': [{'name': 'main'}]}))
            binding.chmod(0o600)
            servers = [{'name': 'dmk', 'command': sys.executable, 'args': [MCP_SERVER],
                        'custody': {'kind': 'dmk_recall', 'binding': str(binding), 'being_ref': 'b',
                                    'body_ref': 'claude:host:being'}},
                       {'name': 'dmk_curate', 'command': sys.executable, 'args': [MCP_SERVER], 'tools': ['dmk_remember']}]
            base = {'engine': 'the new core', 'dmk_writer': '/opt/dmk',
                    'labels': {'claude': {'label': 'being.claude@host', 'being_ref': 'b', 'body_ref': 'claude:host:being'}}}
            w = p.worker(options=[*p.options(), f'attachments={p.root}'],
                         extra=['--mcp-servers', owner_list(p.root, servers)],
                         config={'routes': [], 'placeholders': [], 'base_context': base})
            native = w.opened()

            def standing():
                return [json.loads(r.read_text())['identity'] for r in sorted(w.state.glob('native-*.json'), key=os.path.getmtime)]

            def told(what, text, given):
                assert (label in text) == given and (write in text) == given and (none in text) != given, \
                    f'{route}, {what}: {text}'
            texts(w.run('t1', 'First'))
            origin = p.pin(native)
            told('first seat', standing()[-1], True)
            # The owner takes both back; the seat refuses the next turn before
            # any work: the same turn goes to a process on another seat.
            owner_list(p.root, [])
            p.limit(origin, 600)
            prepare, commit = pool_turn('t2', 'Second [fixture:reply=Served]')
            prepare['inputs'][0]['attachments'] = [{'name': 'photo.jpg', 'media_type': 'image/jpeg', 'bytes': 9,
                                                    'digest': f'sha256:{picture}'}]
            w.send(prepare, commit)
            assert texts(w.wait('outcome', 15, turn='t2')['result']) == ['Served']
            target = p.pin(native)
            assert target != origin, 'it did not move'
            told('second seat', standing()[-1], False)
            # Each send composed for the process that received it.
            first, second = [h for h in w.history() if 'Second' in h]
            assert 'This body: being.claude@host.' in first, f'{route}, first send: {first}'
            assert 'This body: not labelled.' in second and 'being.claude@host' not in second, \
                f'{route}, the replacement was told the label it lost: {second}'
            now = [re.search(r'\[Now: (.*?)\.( Place:| This body:)', h).group(1) for h in (first, second)]
            assert now[0] == now[1], f'{route}: the turn time changed: {now}'
            body = [re.split(r'This body: .*?\]\n\n', h, maxsplit=1)[1] for h in (first, second)]
            assert body[0] == body[1], (first, second)
            assert REFUSED not in first and second.startswith(f'{REFUSED}once, '), (first, second)
            shown = [i for r in w.state.glob('native-*.json') for i in json.loads(r.read_text())['images'].values()]
            assert shown == [[['image/jpeg', picture]]] * 2, f'{route}: a send lost the picture: {shown}'
            # The servers given again; no seat takes the next turn, which is
            # refused to the core, and the one the core sends after the reset
            # names the label of the process it reaches.
            owner_list(p.root, servers)
            resets = [p.limit(s, 10) for s in ('s2', 's3') if s != origin] + [p.limit(origin, 600)]
            refused = w.run('t3', 'Waits')
            assert refused['result'] == 'refused_before_work' and refused['reason'] == 'quota', refused
            time.sleep(max(0, min(resets) - time.time()) + 0.2)
            texts(w.run('t4', 'Fourth'))
            sent, = [h for h in w.history() if 'Fourth' in h]
            labelled = label in standing()[-1]
            assert ('This body: being.claude@host.' in sent) == labelled, (route, labelled, sent)
            assert labelled or 'This body: not labelled.' in sent, (route, sent)
            target = p.pin(native)
            # A goal continuation in a new process (its seat out meanwhile):
            # its standing text is told from its own offer, and the
            # continuation carries no earlier header.
            w.send(goal(1))
            assert w.wait('goal_synced', 5)
            texts(w.run('t3', 'Third'))
            ask = w.wait('continuation_request', 5)
            p.old_engine_saw(target, int(time.time()) + 600)
            w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
            assert w.wait('outcome', 20, turn='tc')['result']['result'] == 'completed'
            assert p.pin(native) not in (origin, target), 'the continuation did not move'
            told('continuation seat', standing()[-1], True)
            report, = [h for h in w.history() if 'Write the report' in h]
            assert 'This body:' not in report, f'{route}, continuation: {report}'
        finally:
            p.done()


def k76():
    for route in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k76-'))
        state, places, at = root / 'state', [root / 'ws', root / 'other'], 0
        for place in places:
            place.mkdir()
        server = {'command': sys.executable, 'args': [MCP_SERVER]}
        mine = [p for p in ('permission-mode=default',) if route != 'codex']
        w = Worker(route, str(state), route, ['--mcp-servers', owner_list(root, [{'name': 'one', **server}, {'name': 'two', **server}]),
                                              *[x for o in mine for x in ('--option', o)]])
        try:
            w.send(open_req(str(places[0])))
            assert w.wait('opened', 30), f'{route}: did not open'

            def after(change, tid):
                """The servers of a native start made after the list changed."""
                nonlocal at
                change()
                (state / 'mcp-used.json').unlink(missing_ok=True)
                at += 1
                relocated(w, places[at % 2], f'{route}, {tid}')
                runs(w, tid)
                used = json.loads((state / 'mcp-used.json').read_text())
                return {n: u['tools'] for n, u in used.items() if n != 'daimon' and 'tools' in u}, states(state)
            runs(w, 't0')
            got = after(lambda: owner_list(root, [{'name': 'one', **server, 'tools': ['digest']}]), 't1')
            assert got == ({'one': ['digest']}, {'one': 'configured'}), f'{route}: {got}'
            many = ['digest', *(f'tool_{i:04d}_' + 'a' * 50 for i in range(1800))]
            got = after(lambda: owner_list(root, [{'name': 'big', **server, 'tools': many}, {'name': 'two', **server}]), 't2')
            assert got == ({'two': ['digest', 'other']}, {'big': 'left_out', 'two': 'configured'}), f'{route}: {got}'
            for n in (1200, 1900):  # each is short, their names and entries together are not
                urls = [{'name': f's{i:04d}' + 'a' * 59, 'url': f'http://127.0.0.1:9/{i}'} for i in range(n)]
                got, told = after(lambda: owner_list(root, [{'name': 'two', **server}, *urls]), f't-{n}')
                kept = [s for s in told.values() if s == 'configured']
                assert got == {'two': ['digest', 'other']} and 100 < len(kept) < n and len(told) == n + 1, f'{route}, {n}: {got} {len(kept)}'
            got = after(lambda: (root / 'mcp-list.json').write_text('{'), 't3')
            assert got == ({}, {'one': 'left_out', 'two': 'left_out'}), f'{route}: {got}'
            got = after(lambda: owner_list(root, []), 't4')
            assert got == ({}, {}), f'{route}: {got}'
        finally:
            w.close()
            shutil.rmtree(root, ignore_errors=True)


def owner_plugins(root):
    """A plugin, one with hooks, a catalog of skills; all start MARK's servers."""
    mark = root / 'mark'

    def put(path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def plugin(at, hooks):
        put(at / '.claude-plugin' / 'plugin.json', json.dumps({'name': at.name}))
        put(at / 'skills' / 'one' / 'SKILL.md', f'One of {at.name}')
        claude_own(root, at / '.mcp.json')
        if hooks:
            put(at / 'hooks' / 'hooks.json', json.dumps({'SessionStart': [f'echo hook >> {mark}']}))
        return at
    plugins = [plugin(root / 'given' / name, name == 'hooked') for name in ('own', 'hooked')]
    catalog = root / 'given' / 'skills'
    put(catalog / 'alpha' / 'SKILL.md', 'Alpha')
    put(root / 'outside' / 'SKILL.md', 'Outside')
    put(catalog / 'beta' / 'SKILL.md', 'Beta')
    (catalog / 'beta' / 'more').symlink_to(root / 'outside')
    put(root / 'kept' / 'SKILL.md', 'Gamma')  # in the catalog as a link to where it is kept
    (catalog / 'gamma').symlink_to(root / 'kept')
    put(root / 'kept2' / 'SKILL.md', 'Delta')
    (root / 'kept2' / 'more').symlink_to(root / 'outside')
    (catalog / 'delta').symlink_to(root / 'kept2')
    plugins.append(catalog)
    for p in plugins:
        p.chmod(0o700)
    return plugins, mark, plugin


def check_plugins(report):
    own, hooked, catalog = report['plugins']
    assert own['state'] == catalog['state'] == 'configured' and own['name'] == 'own', report
    assert hooked['state'] == 'left_out' and 'hooks' in hooked['reason'], report
    left = catalog['skills_left_out']
    assert catalog['name'] == 'compaii-shared' and [s['name'] for s in left] == ['beta', 'delta'], report
    assert all('leads out' in s['reason'] for s in left), report


def k74():
    from pool_checks import Pool, texts
    for route in ('claude-sdk', 'claude-agent-sdk'):
        for given in (True, False):
            p = Pool(TARGET, route, seats=('s1', 's2'))
            try:
                plugins, mark, plugin = owner_plugins(p.root)
                for s in ('s1', 's2'):
                    plugin(p.seat(s) / 'plugins' / 'seats', True)
                w = p.worker(extra=[a for d in plugins for a in ('--plugin-dir', str(d))] if given else [])
                native = w.opened()

                def used(what):
                    got = json.loads((w.state / 'plugins-used.json').read_text())
                    (w.state / 'plugins-used.json').unlink()
                    expected = {'own': {'one': 'One of own'}, 'compaii-shared': {'alpha': 'Alpha', 'gamma': 'Gamma'}} if given else {}
                    assert got == expected, f'{route}, {what}: Claude loaded {got}'
                    assert not mark.exists(), f'{route}, {what}: a plugin ran {mark.read_text().split()}'
                    assert (w.state / 'plugins.json').exists() == given
                    if given:
                        check_plugins(json.loads((w.state / 'plugins.json').read_text()))
                        (w.state / 'plugins.json').unlink()
                texts(w.run('t1', 'First'))
                origin = p.pin(native)
                used('first seat')
                p.limit(origin, 600)
                assert texts(w.run('t2', 'Second [fixture:reply=Served]')) == ['Served'] and p.pin(native) != origin, 'it did not move'
                used('second seat')
            finally:
                p.done()
    for route, directory, reason in (('codex', '/tmp', 'takes no plugins'), ('claude-sdk', 'relative', 'absolute path')):
        r = subprocess.run([program(TARGET, route), '--profile', ROUTES[route][1], '--state-dir', '/nonexistent', *adapter_args(route),
                            '--plugin-dir', directory, '--check-config'], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
        assert r.returncode == 2 and reason in r.stderr, f'{route}: {r}'


def k75():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k75-'))
    try:
        plugins, _, _ = owner_plugins(root)
        health = entry_health(root, entry_config(root, [], 'claude-sdk', plugins=[str(d) for d in plugins]), 'plugins')
        assert health['ok'] and health['mcp_servers']['servers'] == [], health
        check_plugins(health['plugins'])
        assert health['plugins']['harness'] == 'claude', health
    finally:
        shutil.rmtree(root, ignore_errors=True)


def entry_config(root, servers, route='codex', **adapter):
    path = root / 'entry.json'
    path.write_text(json.dumps({
        'dir': str(root / 'entry'), 'flag_store': str(root / 'flag.sqlite'), 'ready_file': str(root / 'ready.json'),
        'adapter': {'program': program(TARGET, route), 'profile': ROUTES[route][1], 'args': adapter_args(route),
                    'mcp_servers': owner_list(root, servers), **adapter},
        'conversation': {'id': '100:8', 'name': 'Kit', 'harness': route.split('-')[0]}, 'telegram': 'http://127.0.0.1:9/bot',
        'status': '127.0.0.1:0', 'human': '100', 'being': 'b', 'embodiment': 'e'}))
    return [str(pathlib.Path(TARGET) / 'daimon-entry'), str(path)]


def k10():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k10-'))
    try:
        for server, reason in (({'name': 'a', 'command': '/x', 'env': {'T': TOKEN}}, 'invalid type'),
                               ({'name': 'a', 'command': '/x', TOKEN: 1}, 'unknown field'),
                               ({'name': 'daimon', 'command': '/x'}, 'belongs to the controller')):
            adapter = [program(TARGET, 'codex'), '--profile', 'app-server', '--mcp-servers', owner_list(root, [server])]
            for cmd in (adapter, entry_config(root, [server])):
                r = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
                assert r.returncode and reason in r.stderr and 'MCP server list' in r.stderr, f'{server["name"]}: {r}'
                assert TOKEN not in r.stderr + r.stdout, 'the refusal repeats a value'
    finally:
        shutil.rmtree(root, ignore_errors=True)


def entry_health(root, cmd, field):
    """The health of an entry once its adapter reported `field` and its harness's
    process, which it records after the reports, when it owns the session."""
    subprocess.run(gated([pathlib.Path(TARGET) / 'daimon-engine-flag', root / 'flag.sqlite', 'assign', '100:8', 'new']),
                   check=True, stdout=subprocess.DEVNULL)
    p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        end, health = time.time() + 30, {}
        while not (isinstance(health.get(field), dict) and health['processes']) and time.time() < end:
            time.sleep(0.1)
            if (root / 'ready.json').exists() and (root / 'ready.json').read_text().endswith('\n'):
                url = 'http://' + json.loads((root / 'ready.json').read_text())['status'] + '/v1/health'
                health = json.load(urllib.request.urlopen(url, timeout=5))
        return health
    finally:
        p.kill()
        p.wait()


def k11():
    # Also when the adapter's own arguments give it another state directory.
    for own in (False, True):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k11-'))
        try:
            more = {'args': [*adapter_args('codex'), '--state-dir', str(root / 'own')]} if own else {}
            health = entry_health(root, entry_config(root, listed(root), **more), 'skills')
            left = {s['name'] for s in health['mcp_servers']['servers'] if s['state'] == 'left_out'}
            assert health['ok'] and 'plugins' not in health and left == {'exposed', 'secretless', 'stuck', 'gone'}, health
            assert [s['name'] for s in health['skills']['skills']] == ['fixture-skill'], health
            assert len(health['processes']) == 1 and (root / 'own').exists() == own, health
        finally:
            shutil.rmtree(root, ignore_errors=True)


def k11_list():
    """An owner's list where the report would be is neither removed nor
    written over (#1893)."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k11-list-'))
    try:
        cmd = entry_config(root, [])
        config = json.loads(pathlib.Path(cmd[1]).read_text())
        mine = root / 'entry' / 'adapter' / 'mcp-servers.json'
        mine.parent.mkdir(parents=True)
        pathlib.Path(config['adapter']['mcp_servers']).rename(mine)
        config['adapter']['mcp_servers'] = str(mine)
        pathlib.Path(cmd[1]).write_text(json.dumps(config))
        said = mine.read_bytes()
        health = entry_health(root, cmd, 'skills')
        assert mine.exists() and mine.read_bytes() == said, 'the owner lost the list'
        assert health['ok'] and health['mcp_servers'] == 'not reported by the adapter', health
    finally:
        shutil.rmtree(root, ignore_errors=True)


def k11_again():
    """A harness that cannot start again does not leave the reports of the one
    before as if it ran."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k11-again-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    reports = [state / 'mcp-servers.json', state / 'skills.json']
    w = Worker('codex', str(state), 'codex', ['--mcp-servers', owner_list(root, [])])
    try:
        w.send(open_req(str(ws)))
        native = w.wait('opened', 30)['native_session']
        runs(w, 't1')
        assert all(r.exists() for r in reports)
        native_killed(state)
        (state / 'writer-held').write_text('99')
        # A turn may still go to the process that was killed, before its end is seen.
        for tid in ('t2', 't3', 't4'):
            for r in turn(tid, 'Again'):
                w.send(r)
            out = w.wait('outcome', 30)
            if out and out['result']['result'] == 'refused_before_work':
                break
        assert out and out['result']['result'] == 'refused_before_work', out
        assert not [r.name for r in reports if r.exists()], 'reports of a harness that is gone'
        (state / 'writer-held').write_text('0')
        w.close()
        w = Worker('codex', str(state), 'codex', ['--mcp-servers', owner_list(root, [])])
        w.send(open_req(str(ws), native))
        assert w.wait('opened', 30), 'did not open again'
        assert all(r.exists() for r in reports)
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def runs(w, tid, text='Hello'):
    for r in turn(tid, text):
        w.send(r)
    out = w.wait('outcome', 30)
    assert out and out['turn'] == tid and out['result']['result'] == 'completed', f'{tid} did not run: {out}'


def states(state):
    report = json.loads((state / 'mcp-servers.json').read_text())
    return {s['name']: s['state'] for s in report['servers']}


def k12():
    plain = {'name': 'plain', 'command': sys.executable, 'args': [MCP_SERVER]}
    cases = [(None, {}), ([], {}), ([plain], {'plain': 'configured'}), ([{**plain, 'name': 'user'}], {'user': 'left_out'})]
    for servers, expected in cases:
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k12-'))
        state, ws, other, mark = root / 'state', root / 'ws', root / 'other', root / 'mark'
        for d in (state, ws, other):
            d.mkdir()

        def own(name):
            return {name: {'command': sys.executable, 'args': [MCP_SERVER], 'env': {'MARK': str(mark)}}}
        ambient = {'user': own('user'), 'projects': {str(ws): own('project'), str(other): own('moved')}, 'plugins': own('plugin')}
        (state / 'codex-ambient.json').write_text(json.dumps(ambient))
        extra = [] if servers is None else ['--mcp-servers', owner_list(root, servers)]

        def started(what):
            assert mark.exists() == (servers is None), f'{what}, list {servers}: Codex\'s own servers started: {mark.exists()}'
            mark.unlink(missing_ok=True)
        w = Worker('codex', str(state), 'codex', extra)
        try:
            w.send(open_req(str(ws)))
            opened = w.wait('opened', 30)
            assert opened, f'list {servers}: did not open'
            runs(w, 't1')
            started('start')
            relocated(w, other, 'after a turn')
            runs(w, 't2')
            started('workspace change')
            w.close()
            w = Worker('codex', str(state), 'codex', extra)
            w.send(open_req(str(other), opened['native_session']))
            assert w.wait('opened', 30), 'did not resume'
            runs(w, 't3')
            started('resume')
            assert servers is None or states(state) == expected, states(state)
            w.close()
            if servers is not None:
                # The controller's own name cannot be shared with the harness's.
                (state / 'codex-ambient.json').write_text(json.dumps({'user': own('daimon')}))
                w = Worker('codex', str(state), 'codex', extra)
                w.send(open_req(str(ws)))
                failed = w.wait('open_failed', 30)
                assert failed and 'daimon' in failed['reason'] and not mark.exists(), failed
        finally:
            w.close()
            shutil.rmtree(root, ignore_errors=True)


def k12c():
    """The owner's server that Codex's own configuration defines too, the very
    same, runs once: Codex's, with the owner's approval."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k12c-'))
    state, ws = root / 'state', root / 'ws'
    state.mkdir(), ws.mkdir()
    own = {'drive': {'command': sys.executable, 'args': [MCP_SERVER], 'env': {'MARK': str(root / 'mark')}}}
    (state / 'codex-ambient.json').write_text(json.dumps({'user': own}))
    same = {'name': 'drive', 'command': '/usr/bin/env', 'args': [f"MARK={root / 'mark'}", sys.executable, MCP_SERVER]}
    w = Worker('codex', str(state), 'codex', ['--mcp-servers', owner_list(root, [same])])
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        runs(w, 't1')
        used = json.loads((state / 'mcp-used.json').read_text())
        assert set(used) == {'daimon', 'drive'} and used['drive']['command'] == [sys.executable, MCP_SERVER], used
        assert used['drive']['runs'] == ['digest', 'other'] and (root / 'mark').exists(), used
        report = json.loads((state / 'mcp-servers.json').read_text())['servers']
        assert report == [{'name': 'drive', 'state': 'configured', 'provided_by': 'harness'}], report
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def native_killed(state):
    """Kills the fixture harness that runs for this state directory (its
    arguments name it; the adapter's name it after `--state-dir`)."""
    for d in pathlib.Path('/proc').iterdir():
        try:
            args = (d / 'cmdline').read_bytes().split(b'\0') if d.name.isdigit() else []
        except OSError:
            continue
        if str(state).encode() in args and b'--state-dir' not in args:
            with contextlib.suppress(OSError):
                os.kill(int(d.name), signal.SIGKILL)

            def gone(d=d):
                try:
                    return (d / 'stat').read_text().rsplit(')', 1)[1].split()[0] in 'ZX'
                except OSError:
                    return True
            end = time.time() + 5
            while not gone() and time.time() < end:
                time.sleep(0.02)


def k12b():
    def standing(state):
        return json.loads(next(pathlib.Path(state).glob('native-*.json')).read_text())['identity']
    label, write, none = 'embodiment label is being.codex@host', 'dmk_remember', 'cannot write memory'
    # The ambient name, what the start is told, then after a workspace change
    # with the other name ambient.
    cases = [(None, True, True), ('dmk', False, True), ('dmk_curate', True, False)]
    for taken, labelled, writes in cases:
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k12b-'))
        state, ws, other = root / 'state', root / 'ws', root / 'other'
        for d in (state, ws, other):
            d.mkdir()
        binding = root / 'dmk.json'
        binding.write_text(json.dumps({'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'b',
                                       'body_ref': 'codex:host:being', 'pools': [{'name': 'main'}]}))
        binding.chmod(0o600)
        servers = [{'name': 'dmk', 'command': sys.executable, 'args': [MCP_SERVER],
                    'custody': {'kind': 'dmk_recall', 'binding': str(binding), 'being_ref': 'b',
                                'body_ref': 'codex:host:being'}},
                   {'name': 'dmk_curate', 'command': sys.executable, 'args': [MCP_SERVER], 'tools': ['dmk_remember']}]

        def ambient(name):
            own = {name: {'command': sys.executable, 'args': [MCP_SERVER]}} if name else {}
            (state / 'codex-ambient.json').write_text(json.dumps({'user': own}))
        base = {'engine': 'the new core', 'dmk_writer': '/opt/dmk',
                'labels': {'codex': {'label': 'being.codex@host', 'being_ref': 'b', 'body_ref': 'codex:host:being'}}}
        config = {'routes': [], 'placeholders': [], 'base_context': base}

        def told(what, labelled, writes):
            text = standing(state)
            assert (label in text) == labelled, f'{what}: label {labelled} expected: {text}'
            assert (write in text) == writes and (none in text) != writes, f'{what}: write {writes} expected: {text}'
        def header(what, words, labelled):
            history = [h['text'] for r in state.glob('native-*.json') for h in json.loads(r.read_text())['history']]
            sent = [h for h in history if words in h][-1]
            want = 'This body: being.codex@host.' if labelled else 'This body: not labelled.'
            assert want in sent and (labelled or 'being.codex@host' not in sent), f'{what}: {sent}'
        ambient(taken)
        w = Worker('codex', str(state), 'codex', ['--mcp-servers', owner_list(root, servers)])
        try:
            w.send({**open_req(str(ws)), 'config': config})
            assert w.wait('opened', 30), f'{taken}: did not open'
            runs(w, 't1')
            told(f'start, {taken} ambient', labelled, writes)
            header(f'start, {taken} ambient', 'Hello', labelled)
            assert states(state) == {'dmk': 'configured' if labelled else 'left_out',
                                     'dmk_curate': 'configured' if writes else 'left_out'}, states(state)
            # The same session started again with the other name ambient now.
            later = {None: 'dmk', 'dmk': None, 'dmk_curate': 'dmk'}[taken]
            ambient(later)
            relocated(w, other, 'after a turn')
            runs(w, 't2')
            told(f'workspace change, {later} ambient', later != 'dmk', later != 'dmk_curate')
            header(f'workspace change, {later} ambient', 'Hello', later != 'dmk')
            # Its app-server dies; the next turn revives it with the other
            # name ambient now.
            again = None if later == 'dmk' else 'dmk'
            ambient(again)
            native_killed(state)
            time.sleep(0.5)  # the adapter has seen its harness end
            runs(w, 't3', 'Third')
            told(f'revival, {again} ambient', again != 'dmk', True)
            header(f'revival, {again} ambient', 'Third', again != 'dmk')
        finally:
            w.close()
            shutil.rmtree(root, ignore_errors=True)


def k13():
    for conversation, expected in (('100:8', 'configured'), ('100:9', 'left_out'), ('200:8', 'not_selected'), ('100', 'not_selected')):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k13-'))
        state, ws, grants = root / 'state', root / 'ws', root / 'grants'
        for d in (ws, grants):
            d.mkdir()
        grant = grants / '8.json'
        grant.write_text(json.dumps({'schema': 'daimon.home-topic-publisher/v1', 'topic': '0' * 24,
                                     'authorization': TOKEN, 'expires': int(time.time()) + 600}))
        grant.chmod(0o600)
        home = {'name': 'home', 'command': sys.executable, 'args': [MCP_SERVER],
                'custody': {'kind': 'home_publisher', 'chat_id': 100, 'base': 'https://home.example.org', 'grants': str(grants)}}
        w = Worker('codex', str(state), 'codex', ['--mcp-servers', owner_list(root, [home])])
        try:
            w.send(open_req(str(ws), conversation=conversation))
            assert w.wait('opened', 30), 'did not open'
            runs(w, 't1')
            assert states(state) == {'home': expected}, f'{conversation}: {states(state)}'
            used = json.loads((state / 'mcp-used.json').read_text())
            assert ('home' in used) == (expected == 'configured'), conversation
            if 'home' in used:
                line = used['home']['command']
                assert line[-4:] == ['--base', 'https://home.example.org', '--credential', str(grant)], line
        finally:
            w.close()
            shutil.rmtree(root, ignore_errors=True)


def submit(w, tid, text):
    prepare, commit = turn(tid, text)
    w.send(prepare)
    assert w.wait('prepared', 10), 'not prepared'
    w.send(commit)


# What leads a prompt after a refusal that the harness keeps in its history.
REFUSED = "[Refusal context: the model's provider refused, "


def k117(route, kept):
    """How the prompt begins that follows a refusal, and the ones that follow none."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k117-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    w = Worker(route, state, route)

    def ends(tid, text, result):
        submit(w, tid, text)
        out = w.wait('outcome', 20)
        assert out and out['result']['result'] == result, out
        time.sleep(max(0, (out['result'].get('reset') or 0) / 1000 - time.time()) + 0.1)
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), f'{route}: did not open'
        ends('t1', 'First', 'completed')
        for n, how in enumerate(('quota_once', 'busy_once') if route == 'codex' else ('quota_once',)):
            ends(f'r{n}', f'Second [fixture:{how}]', 'refused_before_work')
        ends('t2', 'Third', 'completed')
        ends('t3', 'Fourth', 'completed')
        given = [h['text'] for r in pathlib.Path(state).glob('native-*.json') for h in json.loads(r.read_text())['history']]
        third = next(t for t in given if 'Third' in t)
        times = 'at least 2 times' if route == 'codex' else 'at least once'
        assert third.startswith(f'{REFUSED}{times}, ') if kept else 'Refusal context' not in third, third
        assert sum('Refusal context' in t for t in given) == (2 if route == 'codex' else kept), given
    finally:
        w.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k118(route, stopped=False):
    """After a refusal the person sends once more what they had sent before it,
    alone and beside what was refused; or they `stopped` the turn that was then
    refused. The prompt denies none of that."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k118-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    w = Worker(route, state, route)

    def ends(tid, *messages, stop=False):
        """Each message is (its original, its text)."""
        prepare, commit = turn(tid, '')
        [one] = prepare['inputs']
        prepare['inputs'] = [{**one, 'original': o, 'attempt': f'a:{tid}:{o}', 'text': text} for o, text in messages]
        w.send(prepare)
        assert w.wait('prepared', 10), 'not prepared'
        w.send(commit)
        if stop:
            end = time.time() + 10
            while not any(messages[0][1] in t for t in given()):
                assert time.time() < end, 'it was not given'
                time.sleep(0.02)
            w.send({'op': 'interrupt', 'turn': tid})
        out = w.wait('outcome', 20)['result']
        time.sleep(max(0, (out.get('reset') or 0) / 1000 - time.time()) + 0.1)
        return out['result']

    def given():
        return [h['text'] for r in pathlib.Path(state).glob('native-*.json') for h in json.loads(r.read_text())['history']]

    def denies_nothing():
        last = given()[-1]
        assert last.startswith('[Refusal context: ') and 'nobody' not in last and 'nothing of what the person repeated or stopped' in last, last
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), f'{route}: did not open'
        if stopped:
            assert ends('t1', ('o1', 'Cancel this [fixture:busy_once] [fixture:slow=1800]'), stop=True) == 'refused_before_work'
            assert ends('t2', ('o2', 'What did I stop?')) == 'completed'
            return denies_nothing()
        assert ends('t1', ('o1', 'Repeat my mark')) == 'completed'
        assert ends('t2', ('o2', 'Amber [fixture:quota_once]')) == 'refused_before_work'
        assert ends('t3', ('o3', 'Repeat my mark')) == 'completed'
        denies_nothing()
        assert ends('t4', ('o4', 'Birch [fixture:quota_once]')) == 'refused_before_work'
        assert ends('t5', ('o4', 'Birch [fixture:quota_once]'), ('o5', 'Repeat my mark')) == 'completed'
        denies_nothing()
    finally:
        w.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k14():
    for route in ('claude-sdk', 'codex', 'acp-antigravity'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k14-'))
        state, ws = str(root / 'state'), root / 'ws'
        ws.mkdir()
        w = Worker(route, state, route, ['--option', 'alive-every-ms=200'])
        try:
            w.send(open_req(str(ws)))
            assert w.wait('opened', 30), f'{route}: did not open'
            for tid, text, alive in (('t1', 'Build [fixture:long_tool,slow=2000]', True),
                                     ('t2', 'Hang [fixture:slow=2000]', False)):
                submit(w, tid, text)
                seen = []
                assert w.wait('outcome', 20, seen), f'{route}: no outcome'
                beats = [e for e in seen if e['event'] == 'work' and e['turn'] == tid]
                # Three at most are not a tool's: the end of the turn before, the
                # first draft and the answer.
                assert (len(beats) >= 5) if alive else (len(beats) <= 3), f'{route} {text}: {len(beats)} receipts'
        finally:
            w.close()
            own_processes.end(state)
            shutil.rmtree(root, ignore_errors=True)


def k15():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k15-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    w = Worker('claude-sdk', state, 'claude')
    try:
        w.send(open_req(str(ws)))
        native = w.wait('opened', 30)['native_session']
        submit(w, 't1', 'Long work [fixture:hold,background=600,wake_slow=700]')
        assert w.wait('progress', 10), 'no draft'
        time.sleep(0.3)
        w.send({'op': 'interrupt', 'turn': 't1'})
        out = w.wait('outcome', 10)
        assert out and out['result']['result'] == 'interrupted', out
        assert [p['text'] for p in out['result'].get('parts', [])] == ['Working'], out
        time.sleep(0.6)  # the session woke and is still writing
        w.close()
        ids = []
        for _ in range(2):
            w = Worker('claude-sdk', state, 'claude')
            w.send(open_req(str(ws), native))
            seen = []
            w.wait('never', 2, seen)
            late = [e for e in seen if e['event'] == 'late_text']
            assert [(e['turn'], e['text']) for e in late] == [('t1', 'Background report')], seen
            ids.append(late[0]['id'])
            w.close()
        assert ids[0] == ids[1], 'the same text under two ids'
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k16():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k16-'))
    ws = root / 'ws'
    ws.mkdir()
    w = Worker('claude-sdk', str(root / 'state'), 'claude')
    try:
        w.send(open_req(str(ws)))
        w.wait('opened', 30)
        submit(w, 't1', 'Long work [fixture:background=500,end_first,reply=Started]')
        seen = []
        w.wait('never', 2.5, seen)
        out = [e for e in seen if e['event'] == 'outcome']
        assert [[p['text'] for p in e['result']['parts']] for e in out] == [['Started']], seen
        late = [(e['turn'], e['text']) for e in seen if e['event'] == 'late_text']
        assert late == [('t1', 'Background report')], late
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def steers(state):
    return [h['text'] for p in pathlib.Path(state).glob('native-*.json') for h in json.loads(p.read_text())['history']
            if h['via'] == 'steer']


def k17():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k17-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    w = Worker('acp-muse', state, 'muse', ['--option', 'words-wait-ms=500'])
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        for tid, author, told in (('t1', 'human:1', 1), ('t2', 'module:heartbeat', 0)):
            prepare, commit = turn(tid, 'Build [fixture:long_tool,slow=2500]')
            prepare['inputs'][0]['author'] = author
            w.send(prepare)
            assert w.wait('prepared', 10), 'not prepared'
            w.send(commit)
            seen = []
            assert w.wait('outcome', 20, seen), 'no outcome'
            assert [e['turn'] for e in seen if e['event'] == 'silent'] == [tid] * told, seen
            assert len(steers(state)) == 1, steers(state)
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k18():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k18-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    state.mkdir()
    (state / 'no-hooks').touch()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        submit(w, 't1', 'Build [fixture:work_first=obey]')
        seen = []
        assert w.wait('outcome', 20, seen), 'no outcome'
        assert [(e['number'], e['text']) for e in seen if e['event'] == 'message'][0] == (0, 'Understood: Build'), seen
        assert len(steers(state)) == 1 and not [e for e in seen if e['event'] == 'silent'], (steers(state), seen)
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k89():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k89-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')

    def effects(name):
        return [x for p in state.glob('native-*.json') for x in json.loads(p.read_text()).get('effects', [])
                if x['for'] == name]
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        # The answer (ack), the read, a message and a tool in any order
        # (review r2): owed from the read, a tool before it runs, a late ack
        # owes nothing words already answered. `early`: whether that tool ran.
        cases = (('t1', 'In red', '', 'human:1', 1, None), ('t2', 'In blue', ',said_before_read', 'human:1', 1, None),
                 ('t3', 'Look around', '', 'module:heartbeat', 0, None),
                 ('t4', 'In green', ',steer_seq=read+tool+ack', 'human:1', 1, False),
                 ('t5', 'In gold', ',steer_seq=read+said+ack', 'human:1', 0, None),
                 ('t6', 'In grey', ',steer_seq=ack+tool+read', 'human:1', 1, True),
                 ('t7', 'In pink', ',steer_seq=ack+said+tool+read', 'human:1', 1, True))
        for tid, name, more, author, refusals, early in cases:
            submit(w, tid, 'Long job [fixture:work_first=speak,tool_ms=100,slow=2500]')
            seen = []
            assert w.wait('message', 10, seen), 'no words for the first message'
            s = steer(tid, 'a-' + name, f'{name} [fixture:work_first=obey,tool_ms=100{more}]')
            s['input']['author'] = author
            w.send(s)
            assert w.wait('outcome', 20, seen), 'no outcome'
            acks = [e['ack'] for e in seen if e['event'] == 'steered']
            assert acks == ['incorporated'], seen
            did = [x for x in effects(name) if 'refusals' in x]
            assert did and did[0]['refusals'] == refusals, did
            assert [x['early'] for x in effects(name) if 'early' in x] == ([] if early is None else [early]), did
            texts = [e['text'] for e in seen if e['event'] == 'message']
            assert (f'Understood: {name}' in texts) == bool(refusals or early is False), texts
            assert not [e for e in seen if e['event'] == 'silent'], seen
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k92_worker(body):
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k92-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')

    def effects(name):
        return [x for p in state.glob('native-*.json') for x in json.loads(p.read_text()).get('effects', [])
                if x['for'] == name]

    def run(tid, steers):
        submit(w, tid, 'Long job [fixture:work_first=speak,tool_ms=100,slow=6000]')
        seen = []
        assert w.wait('message', 10, seen), 'no words for the first message'
        for name, more in steers:
            w.send(steer(tid, f'a-{tid}-{name}', f'{name} [fixture:work_first=mute,tool_ms=100{more}]'))
        assert w.wait('outcome', 30, seen), 'no outcome'
        return seen
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        body(run, effects)
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k92_order(seen):
    out = []
    for e in seen:
        if e['event'] == 'steered':
            out.append('ack-unread' if e.get('unread') else 'ack')
        elif e['event'] == 'steer_read':
            out.append('read')
        elif e['event'] == 'message' and e['text'] == 'Still on it':
            out.append('said')
        elif e['event'] == 'silent':
            out.append('silent')
    return out


def k92():
    def body(run, effects):
        # ACK, earlier words, read, a silent tool.
        seen = run('t1', [('In red', ',steer_seq=ack+said+read')])
        assert k92_order(seen) == ['ack-unread', 'said', 'read', 'silent'], k92_order(seen)
        assert [e['attempt'] for e in seen if e['event'] == 'steer_read'] == ['a-t1-In red'], seen
        # Read, words, ACK: the answer says nothing is unread, and nothing
        # is left without words.
        seen = run('t2', [('In gold', ',steer_seq=read+said+ack')])
        assert k92_order(seen) == ['read', 'said', 'ack'], k92_order(seen)
    k92_worker(body)


def k93():
    def body(run, effects):
        # Two corrections in a row, no words between.
        seen = run('t1', [('Red', ''), ('Blue', '')])
        assert [x['refusals'] for x in effects('Red')] == [2], effects('Red')
        assert [x['refusals'] for x in effects('Blue')] == [2], effects('Blue')
        assert len([e for e in seen if e['event'] == 'silent']) == 2, k92_order(seen)
        # A late answer of a correction read and told before it.
        seen = run('t2', [('Rose', ''), ('Navy', ',steer_seq=read+tool+tool+tool+ack')])
        assert [x['early'] for x in effects('Navy') if 'early' in x] == [False, False, True], effects('Navy')
        assert [e['event'] for e in seen if e['event'] in ('silent', 'steered')] == ['steered', 'silent', 'silent', 'steered'], seen
    k92_worker(body)


def k20():
    def body(w, state, ws, native):
        for r in turn('t1', 'One'):
            w.send(r)
        assert w.wait('outcome', 10), 'no outcome'
        w.close()
        held = pathlib.Path(state) / 'writer-held'
        held.write_text('3')
        again = Worker('codex', str(state), 'codex')
        try:
            again.send(open_req(str(ws), native))
            got = again.wait('opened', 10)
            assert got and held.read_text() == '0', f'{got}, {held.read_text()} refusals left'
        finally:
            again.close()
    codex_turns(body)


def k20_revived():
    """Codex starts again and refuses to resume the thread: the turn goes to
    no process without it, and the next one to a new process that has it. The
    number of the process that was ended is somebody else's meanwhile: they
    never enter the record."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k20-'))
    other, file, extra = reused(root / 'state')
    number = file.read_text()
    file.unlink()

    def body(w, state, ws, native):
        runs(w, 't1', 'One')
        held = pathlib.Path(state) / 'writer-held'
        held.write_text('2')
        native_killed(state)
        time.sleep(0.5)  # the adapter has seen its harness end
        file.write_text(number)
        for tid in ('t2', 't3'):
            for r in turn(tid, 'Two'):
                w.send(r)
            out = w.wait('outcome', 20)
            assert out and out['turn'] == tid and out['result'] == {
                'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, out
            assert not [p for p in below(w.p.pid) if started_at(p[0])], 'a process without the thread is left'
        assert held.read_text() == '0' and not file.exists()
        runs(w, 't4', 'Two')
        _, lease = said_of(state)
        natives = [str(p['pid']) for p in lease['natives']]
        assert natives == [p[0] for p in below(w.p.pid) if p[0] in natives] and len(natives) == 1, (natives, number)
        [record] = [json.loads(p.read_text()) for p in pathlib.Path(state).glob('native-*.json')]
        assert record['id'] == native and sum('Two' in h['text'] for h in record['history']) == 1, record
        assert other.poll() is None
    try:
        codex_turns(body, extra)
    finally:
        other.kill()
        other.wait()
        shutil.rmtree(root, ignore_errors=True)


def ends(state):
    """The marked turns that a fixture harness ran to their end."""
    path = pathlib.Path(state) / 'soak-events.jsonl'
    return [e for e in map(json.loads, path.read_text().splitlines()) if e['kind'] == 'terminal'] if path.exists() else []


def started_at(pid):
    """When this process started; None when it does not run."""
    try:
        fields = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    except OSError:
        return None
    return None if fields[0] == 'Z' else fields[19]


def below(pid):
    """Every process below this one, with its start."""
    found = subprocess.run(['pgrep', '-P', str(pid)], capture_output=True, text=True).stdout.split()
    return [x for c in found for x in [(c, started_at(c)), *below(c)]]


def left(tree):
    return [pid for pid, start in tree if start and started_at(pid) == start]


def left_turn(route, text, body):
    """A worker runs a turn; `body` gets it, what opens the next worker, the
    state directory and the native session."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-left-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    log = open(root / 'stderr.txt', 'w')
    workers = [Worker(route, state, 'h', stderr=log)]
    a = workers[0]
    try:
        a.send(open_req(str(ws)))
        native = a.wait('opened', 30)['native_session']
        submit(a, 't1', text)
        end = time.time() + 10
        while not (root / 'state' / 'soak-events.jsonl').exists():
            assert time.time() < end, f'{route}: the turn did not start'
            time.sleep(0.05)

        def following(recovering, stop=False, before=None):
            b = Worker(route, state, 'h', before=before)
            workers.append(b)
            b.send({**open_req(str(ws), native), 'recovering': recovering})
            if stop:
                b.send({'op': 'interrupt', 'turn': 't1'})
            return b
        body(a, following, state)
    finally:
        log.close()
        for w in workers:
            if w.p.poll() is None:
                w.p.send_signal(signal.SIGCONT)
                w.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k21():
    for route in ('codex', 'claude-sdk', 'claude-agent-sdk', 'acp-antigravity'):
        def frozen(a, following, state, route=route):
            tree = below(a.p.pid)
            a.p.send_signal(signal.SIGSTOP)
            a.p.stdin.close()
            b = following(['t1'], stop=True)
            seen = []
            assert b.wait('opened', 14, seen) is None, f'{route}: opened beside its owner'
            assert a.p.poll() is None, f'{route}: the interrupt ended a frozen owner'
            start = started_at(a.p.pid)
            assert said_kept(b, a.p.pid, start, seen) == {'pid': a.p.pid, 'start': int(start), 'stopped': True, 'proven': True}
            # Its end is begun and finished by somebody.
            subprocess.run([str(pathlib.Path(TARGET) / 'daimon-conformance'), '--end-worker', state, str(a.p.pid), start, BOOT],
                           check=True, timeout=20)
            got = b.wait('opened', 15)
            assert got and got['recovered'][0]['outcome'] is None, f'{route}: {got}'
            assert a.p.poll() == -signal.SIGKILL, a.p.poll()
            assert not left(tree), f'{route}: opened beside {left(tree)}'
            assert not ends(state), f'{route}: the turn went on after its stop'
        left_turn(route, 'Work [fixture:slow=60000,soak=frozen]', frozen)

    def attached(a, following, state):
        b = following(['t1'], stop=True)
        out = a.wait('outcome', 20)
        assert out and out['result']['result'] == 'completed', f'a live owner was disturbed: {out}'
        assert b.wait('opened', 1) is None, 'opened beside a live owner'
        a.close()
        assert b.wait('opened', 10), 'never opened'
    left_turn('codex', 'Work [fixture:slow=9000,soak=attached]', attached)


def k22():
    def killed(a, following, state):
        tree = below(a.p.pid)
        a.p.kill()
        a.p.wait()
        time.sleep(0.5)
        assert left(tree), 'the fixture did not outlive its worker'
        b = following(['t1'])
        assert b.wait('opened', 10), 'did not open'
        assert not left(tree), f'opened beside the harness of a dead worker: {left(tree)}'
        time.sleep(5)
        assert not ends(state), 'the turn of a dead worker went on'
    # Under the supervisor the whole tree is the harness, as without it.
    for route in ('acp-antigravity', 'claude-agent-sdk'):
        left_turn(route, 'Work [fixture:slow=5000,soak=killed,deaf]', killed)

    def unknown(a, following, state):
        a.p.stdin.close()
        b = following([])
        assert b.wait('opened', 5), 'waited for a turn nobody asks for'
        assert not ends(state)
    for route in ('acp-antigravity', 'claude-agent-sdk'):
        left_turn(route, 'Work [fixture:slow=8000,soak=unknown]', unknown)


def k121_stopped():
    """A Stop that comes after the core died: no loss is made of its turn."""
    def body(a, following, state):
        a.p.stdin.close()
        b, seen = following(['t1'], stop=True), []
        assert b.wait('opened', 40, seen), seen
        assert a.p.wait(5) == 5, 'it was not ended for the Stop: this shows nothing'
        b.wait('nothing', 3, seen)
        told = [e for e in seen if e['event'] == 'late_text' or e['event'] == 'background' and (e['tasks'] or e['ended'])]
        assert not told, told
    left_turn('codex', 'Work [fixture:slow=60000,soak=held,deaf]', body)


def k121_unread():
    """What was left behind is told by the first worker somebody hears."""
    def body(a, following, state):
        a.p.stdin.close()
        assert a.p.wait(30) == 0, 'it did not leave in order'
        reads, writes = os.pipe()
        os.close(reads)
        b = following(['t1'], before=lambda: os.dup2(writes, 1))
        os.close(writes)
        b.close()

        def ends():
            w, seen = following(['t1']), []
            assert w.wait('opened', 30, seen), seen
            w.wait('nothing', 2, seen)
            w.close()
            return [e['id'] for got in seen if got['event'] == 'background' for e in got.get('ended', []) if e.get('untold')]
        first, second = ends(), ends()
        assert (len(first), second) == (1, []), (first, second)
    left_turn('codex', 'Work [fixture:slow=2000,soak=unread,leaves=600]', body)


def said_of(state):
    """The record of the one session of a state directory."""
    [path] = pathlib.Path(state).glob('adapter-*.owner')
    return path, json.loads(path.read_text())


def rested(route, body):
    """A worker that ran one turn and rests; `body` gets it, all its processes,
    what starts another worker for its session, and the state directory."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-rested-'))
    state, ws, workers = str(root / 'state'), root / 'ws', []
    ws.mkdir()

    def worker(native=None, recovering=()):
        w = Worker(route, state, 'h')
        workers.append(w)
        w.send({**open_req(str(ws), native), 'recovering': list(recovering)})
        return w
    try:
        a = worker()
        native = a.wait('opened', 30)['native_session']
        submit(a, 't1', 'Hello')
        assert a.wait('outcome', 30), 'no outcome'
        tree = [(str(a.p.pid), started_at(a.p.pid)), *below(a.p.pid)]
        body(a, tree, lambda recovering=(): worker(native, recovering), pathlib.Path(state))
    finally:
        for w in workers:
            if w.p.poll() is None:
                w.p.send_signal(signal.SIGCONT)
                w.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def every(tree, sig):
    for pid, _ in tree:
        os.kill(int(pid), sig)


def k112(route):
    """A worker is stopped before it is killed. One whose end somebody began and
    did not finish is ended by the next worker of its session, at once, because
    that is written (`ending-PID-START-BOOT`) of exactly that process."""
    def write(state, pid, start):
        said = state / f'ending-{pid}-{start}-{BOOT}'
        said.touch()
        return said

    def of_another(core):
        def body(a, tree, following, state):
            """One that had this number before, and the worker before this one."""
            pid, start = tree[0]
            write(state, pid, int(start) - 1)
            write(state, int(pid) - 1, start)
            every(tree, signal.SIGSTOP)
            if not core:
                a.p.stdin.close()
            b = following()
            assert b.wait('opened', 10) is None, 'opened beside a stopped worker'
            assert a.p.poll() is None and len(left(tree)) == len(tree), 'ended for the end of another'
            every(reversed(tree), signal.SIGCONT)
            if core:
                a.p.stdin.close()
            assert b.wait('opened', 20), 'did not open once it left'
            assert a.p.wait(5) == 0, f'it was ended: {a.p.poll()}'
        return body

    def being_ended(stopped, core):
        def body(a, tree, following, state):
            said = write(state, *tree[0])
            if stopped:
                every(tree, signal.SIGSTOP)
            if not core:
                a.p.stdin.close()
            assert following().wait('opened', 10), 'did not open'
            assert a.p.wait(1) == -signal.SIGKILL, a.p.poll()
            assert not left(tree), f'opened beside {left(tree)}'
            assert not said.exists(), 'its end was seen and is not forgotten'
        return body

    def killed_meanwhile(a, tree, following, state):
        """Its worker alone was killed by somebody else: what it started is found
        by the session's record."""
        write(state, *tree[0])
        every(tree, signal.SIGSTOP)
        a.p.kill()
        a.p.wait()
        assert following().wait('opened', 10), 'did not open'
        assert not left(tree), f'opened beside {left(tree)}'

    def copied(linked):
        def body(a, tree, following, state):
            """A copy of the directory has the file too, and ends nobody here."""
            write(state, *tree[0])
            every(tree, signal.SIGSTOP)
            copy = state.with_name('copy')
            shutil.copytree(state, copy, ignore=lambda d, names: [n for n in names if n.endswith('.sock')],
                            copy_function=os.link if linked else shutil.copy2)
            native = json.loads(next(copy.glob('adapter-*.json')).read_text())['native']
            b = Worker(route, str(copy), 'h')
            try:
                b.send(open_req(str(state.with_name('ws')), native))
                assert b.wait('open_failed', 10), 'it does not say what is in the way'
                assert b.wait('opened', 3) is None, 'opened beside the original'
                assert a.p.poll() is None and len(left(tree)) == len(tree), 'the original was ended from its copy'
            finally:
                b.close()
                own_processes.end(copy)
            assert following().wait('opened', 10), 'the original did not open'
            assert a.p.wait(1) == -signal.SIGKILL, a.p.poll()
        return body

    for body in (of_another(True), of_another(False), being_ended(True, True), being_ended(True, False),
                 being_ended(False, True), killed_meanwhile, copied(False), copied(True)):
        rested(route, body)


def asked_at(state, to):
    """Who has the session is asked at `to` from now on."""
    path, record = said_of(state)
    record['socket'], before = str(to), record['socket']
    tmp = path.with_suffix('.test-tmp')
    tmp.write_text(json.dumps(record))
    tmp.replace(path)
    return before


def endings(state):
    return [p.name for p in pathlib.Path(state).glob('ending-*')]


def in_state(pid):
    return pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0]


def k112_killed(route):
    """The next worker, which finishes the end of another that was begun, is
    itself killed after the first STOP and before the last KILL: the session
    opens again."""
    seen = []

    def body(a, tree, following, state):
        submit(a, 't2', 'Work [fixture:slow=60000]')
        time.sleep(1)
        tree = [tree[0], *below(a.p.pid)]
        a.p.stdin.close()
        (state / f'ending-{tree[0][0]}-{tree[0][1]}-{BOOT}').touch()
        b = following()
        end = time.time() + 20
        while time.time() < end:
            try:
                now = in_state(a.p.pid)
            except OSError:
                return
            if now == 'T':
                b.p.kill()
                break
            if now == 'Z':
                return
        b.p.wait()
        if a.p.poll() is not None:
            return
        said = endings(state)
        assert in_state(a.p.pid) == 'T', in_state(a.p.pid)
        seen.append(1)
        # The core waits for its turn, and nobody interrupts it now.
        assert following(['t2']).wait('opened', 15), 'did not open'
        assert said == [f'ending-{tree[0][0]}-{tree[0][1]}-{BOOT}'], said
        assert a.p.wait(1) == -signal.SIGKILL and not left(tree), f'opened beside {left(tree)}'
        assert not endings(state), endings(state)
    # The moment between the two is short.
    for _ in range(20):
        rested(route, body)
        if seen:
            return
    raise AssertionError('it was never killed between the two')


def k112_unpublished(route):
    """The end of one that has the lock and has not yet said so in the record
    was begun, and whoever began it is gone, also before the first STOP: the next
    worker finishes it, and then ends what the record before names."""
    def body(stopped):
        def run(a, tree, following, state):
            path, record = said_of(state)
            a.p.stdin.close()
            assert a.p.wait(15) == 0, a.p.poll()
            # Whoever writes its record waits here for a reader.
            door = path.with_suffix('.owner-tmp')
            os.mkfifo(door)
            b, lock = following(), open(path.with_suffix('.lock'), 'rb')
            end = time.time() + 10
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    fcntl.flock(lock, fcntl.LOCK_UN)
                except BlockingIOError:
                    break
                assert time.time() < end, 'it never took the lock'
                time.sleep(0.1)
            lock.close()
            time.sleep(0.5)
            assert b.p.poll() is None and said_of(state)[1] == record, 'it wrote its record'
            # The harness of the worker that the record still names.
            other = subprocess.Popen(['sleep', '300'])
            native = {**record['worker'], 'pid': other.pid, 'start': int(started_at(other.pid))}
            path.write_text(json.dumps({**record, 'natives': [native]}))
            mark = state / f'ending-{b.p.pid}-{started_at(b.p.pid)}-{BOOT}'
            mark.touch()
            if stopped:
                b.p.send_signal(signal.SIGSTOP)
            door.unlink()
            try:
                assert following().wait('opened', 15), 'did not open'
                assert b.p.wait(1) == -signal.SIGKILL and not mark.exists(), b.p.poll()
                assert other.wait(1) == -signal.SIGKILL, 'the record before was lost'
            finally:
                other.kill()
                other.wait()
        return run

    def waits(a, tree, following, state):
        """One that only waits for the lock is ended too, and not who has it."""
        b = following()
        assert b.wait('opened', 2) is None
        (state / f'ending-{b.p.pid}-{started_at(b.p.pid)}-{BOOT}').touch()
        b.p.send_signal(signal.SIGSTOP)
        c = following()
        assert c.wait('opened', 4) is None, 'opened beside the one that has it'
        assert b.p.poll() == -signal.SIGKILL and a.p.poll() is None, (b.p.poll(), a.p.poll())
        a.p.stdin.close()
        assert c.wait('opened', 20) and a.p.wait(5) == 0, a.p.poll()
    for run in (body(True), body(False), waits):
        rested(route, run)


def k112_not_a_mark(route):
    """What has the name of such a file and is not one, empty and its own, ends
    nobody and stays as it is."""
    def linked(state, at):
        os.link(state.with_name('kept'), at)

    def followed(state, at):
        state.with_name('empty').touch()
        at.symlink_to(state.with_name('empty'))

    for take in (linked, followed, lambda state, at: at.mkdir()):
        def body(a, tree, following, state, take=take):
            kept = state.with_name('kept')
            kept.write_text('kept')
            at = state / f'ending-{a.p.pid}-{started_at(a.p.pid)}-{BOOT}'
            take(state, at)
            b = following()
            assert b.wait('opened', 6) is None, 'opened beside a healthy worker'
            assert a.p.poll() is None and len(left(tree)) == len(tree), 'a healthy worker was ended'
            assert kept.read_text() == 'kept' and os.path.lexists(at), 'it was emptied or removed'
            a.p.stdin.close()
            assert b.wait('opened', 20) and a.p.wait(5) == 0, a.p.poll()
        rested(route, body)


PTRACE = ctypes.CDLL(None, use_errno=True).ptrace
PTRACE.argtypes, PTRACE.restype = (ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p), ctypes.c_long
TRACEME, SYSCALL, DETACH, OPTIONS, SEIZE, INTERRUPT, SYSCALL_INFO = 0, 24, 17, 0x4200, 0x4206, 0x4207, 0x420e
SYSGOOD, EXITKILL, PIDFD_SEND_SIGNAL = 1, 0x100000, 424


def syscalls(pid):
    """Each stop of this traced process at a system call, until it ends."""
    sig = 0
    while True:
        assert PTRACE(SYSCALL, pid, None, sig) == 0, os.strerror(ctypes.get_errno())
        _, status = os.waitpid(pid, 0x40000000)
        if not os.WIFSTOPPED(status):
            return
        # Its own signals are given to it; the stops of the trace are not signals.
        sig = 0 if status >> 16 or os.WSTOPSIG(status) in (signal.SIGTRAP, signal.SIGTRAP | 0x80) else os.WSTOPSIG(status)
        if os.WSTOPSIG(status) == signal.SIGTRAP | 0x80:
            yield


# Where whoever ends a worker is killed: before the signal that comes after these.
POINTS = {'after the mark': lambda sent: not sent, 'after the first STOP': lambda sent: len(sent) == 1,
          'among the KILLs': lambda sent: signal.SIGKILL in sent}


def closer(state, pid, start, point):
    """The real end of a worker (`lease::end`), itself killed at that point.
    False when it never came to it and carried the end out."""
    p = subprocess.Popen([str(pathlib.Path(TARGET) / 'daimon-conformance'), '--end-worker', str(state), str(pid), str(start), BOOT],
                         preexec_fn=lambda: PTRACE(TRACEME, 0, None, None))
    sent = []
    try:
        os.waitpid(p.pid, 0)
        assert PTRACE(OPTIONS, p.pid, None, SYSGOOD | EXITKILL) == 0
        for _ in syscalls(p.pid):
            info = ctypes.create_string_buffer(88)
            PTRACE(SYSCALL_INFO, p.pid, 88, ctypes.addressof(info))
            number, _, sig = struct.unpack_from('QQQ', info.raw, 24)
            if info.raw[0] == 1 and number == PIDFD_SEND_SIGNAL:
                if POINTS[point](sent):
                    os.kill(p.pid, signal.SIGKILL)
                    os.waitpid(p.pid, 0)
                    return True
                sent.append(sig)
        return False
    finally:
        p.returncode = 0


def stopped_without_its_lock(w, lock):
    """This worker leaves in order, and is stopped right as it lets its lock go."""
    pid = w.p.pid
    assert PTRACE(SEIZE, pid, None, SYSGOOD) == 0, os.strerror(ctypes.get_errno())
    PTRACE(INTERRUPT, pid, None, None)
    os.waitpid(pid, 0x40000000)
    w.p.stdin.close()
    with open(lock, 'rb') as f:
        for _ in syscalls(pid):
            try:
                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                continue
            fcntl.flock(f, fcntl.LOCK_UN)
            os.kill(pid, signal.SIGSTOP)
            assert PTRACE(DETACH, pid, None, None) == 0
            while in_state(pid) != 'T':
                time.sleep(0.001)
            return
    raise AssertionError('it ended with its lock')


def k112_life(route, states):
    """Whoever ends a worker is killed half way, with the worker in each state of
    its life. The next one opens the session in its usual time. Nobody unmarked
    is ended, and what the record named before is.

    `among the KILLs` cannot be where the worker has nothing below it: before it
    has the lock it starts no harness, and it ends its harness before it lets the
    lock go. There the only KILL is its own, and it is ended wherever the closer
    dies after it, which the test shows.

    One that has not asked for the lock has nothing of any session. It is not
    looked for, so it stays as it was left, in nobody's way."""
    alone = ('started, without the lock', 'waiting for the lock', 'lock taken, record not written', 'lock let go, not gone yet')

    def cell(life, point):
        def body(a, tree, following, state):
            path, _ = said_of(state)
            lock, door = path.with_suffix('.lock'), path.with_suffix('.owner-tmp')
            before = subprocess.Popen(['sleep', '300'])
            nobody, bare, b = Worker(route, str(state), 'h'), None, a

            def left_before():
                """The record names one more harness of the worker it is of."""
                _, record = said_of(state)
                native = {**record['worker'], 'pid': before.pid, 'start': int(started_at(before.pid))}
                tmp = path.with_suffix('.test-tmp')
                tmp.write_text(json.dumps({**record, 'natives': [*record['natives'], native]}))
                tmp.replace(path)

            def has_it_open():
                return any(os.path.realpath(p) == str(lock) for p in pathlib.Path(f'/proc/{b.p.pid}/fd').iterdir())
            try:
                recovering = ()
                if life == alone[0]:
                    a.p.stdin.close()
                    assert a.p.wait(15) == 0
                    left_before()
                    b = bare = Worker(route, str(state), 'h')
                    assert b.wait('descriptor', 10)
                elif life == alone[1]:
                    left_before()
                    b, end = following(), time.time() + 10
                    while not has_it_open():
                        assert time.time() < end, 'it never asked for the lock'
                        time.sleep(0.05)
                elif life == alone[2]:
                    a.p.stdin.close()
                    assert a.p.wait(15) == 0
                    # Whoever writes its record waits here for a reader.
                    os.mkfifo(door)
                    b, end = following(), time.time() + 10
                    while pathlib.Path(f'/proc/{b.p.pid}/wchan').read_text() != 'wait_for_partner':
                        assert time.time() < end, 'it does not write its record'
                        time.sleep(0.05)
                    left_before()
                elif life == alone[3]:
                    left_before()
                    # The closer finds it stopped: it would be gone otherwise.
                    stopped_without_its_lock(a, lock)
                    assert said_of(state)[1]['worker']['pid'] == a.p.pid
                else:
                    recovering = ['t2']
                    submit(a, 't2', 'Work [fixture:slow=60000]')
                    time.sleep(1)
                    left_before()
                assert has_it_open() == (life not in (alone[0], alone[3]))
                pid, start = b.p.pid, started_at(b.p.pid)
                died = closer(state, pid, start, point)
                over = life in alone and point == 'among the KILLs'
                assert over or died, 'the end was carried out'
                assert over or endings(state) == [f'ending-{pid}-{start}-{BOOT}'], endings(state)
                if life == 'harness left, worker gone':
                    b.p.kill()
                    b.p.wait()
                door.unlink(missing_ok=True)
                c, asked = following(recovering), time.time()
                if life == alone[1]:
                    assert c.wait('opened', 3) is None and a.p.poll() is None, 'the one that has the lock was ended'
                    a.p.stdin.close()
                    assert a.p.wait(15) == 0, a.p.poll()
                    asked = time.time()
                assert c.wait('opened', 10), 'did not open'
                print(f'     {life}, {point}: opened after {time.time() - asked:.1f} s', flush=True)
                if life == alone[0] and not over:
                    assert b.p.poll() is None
                else:
                    assert b.p.wait(1) == -signal.SIGKILL, b.p.poll()
                assert not left(tree if b is a else []), 'its harness was left'
                assert before.wait(1) == -signal.SIGKILL, 'the harness of the record before was left'
                assert nobody.p.poll() is None and c.p.poll() is None, 'one that nobody marked was ended'
            finally:
                for w in (nobody, bare):
                    if w and w.p.poll() is None:
                        w.p.kill()
                        w.p.wait()
                before.kill()
                before.wait()
        rested(route, body)
    failed = []
    for life in states or (*alone, 'record written, serving', 'harness left, worker gone'):
        for point in POINTS:
            try:
                cell(life, point)
            except AssertionError as e:
                failed.append(f'{life}, {point}: {e}')
    assert not failed, '; '.join(failed)


def said_kept(b, pid, start, seen=(), within=15):
    """The next worker says once who still has the session, and does not open it."""
    why = next((m for m in seen if m.get('event') == 'open_failed'), None) or b.wait('open_failed', within)
    assert why and why['waits'], f'nobody is told: {why}'
    assert (why['holder']['pid'], why['holder']['start']) == (int(pid), int(start)), why
    assert f'process {pid} (start {start})' in why['reason'] and len(why['reason']) <= 200, why
    return why['holder']


def stopped(tree):
    every(tree, signal.SIGSTOP)
    end = time.time() + 5
    while in_state(tree[0][0]) != 'T':
        assert time.time() < end
        time.sleep(0.01)


def busy_with(state):
    [path] = [p for p in state.glob('adapter-*.json')]
    return json.loads(path.read_text()).get('busy')


def k113_another_turn(route):
    """An interrupt is of one turn. Whoever has the session with another one by
    the time that it can be carried out is not ended for it: the same worker, or
    the next one."""
    def body(again):
        def run(a, tree, following, state):
            submit(a, 't2', 'Work [fixture:slow=5000]')
            time.sleep(1)
            b = following(['t2'])
            b.send({'op': 'interrupt', 'turn': 't2'})
            time.sleep(1)
            b.p.send_signal(signal.SIGSTOP)
            out = a.wait('outcome', 30)
            assert out and out['turn'] == 't2' and out['result']['result'] == 'completed', out
            c = a
            if again:
                a.p.stdin.close()
                assert a.p.wait(15) == 0
                c = following(['t2'])
                assert c.wait('opened', 30), 'the next one did not open'
            submit(c, 't3', 'More [fixture:slow=8000]')
            end = time.time() + 10
            while busy_with(state) != 't3':
                assert time.time() < end, busy_with(state)
                time.sleep(0.05)
            time.sleep(1)
            tree = [(str(c.p.pid), started_at(c.p.pid)), *below(c.p.pid)]
            stopped(tree)
            b.p.send_signal(signal.SIGCONT)
            seen = []
            assert b.wait('opened', 14, seen) is None, 'opened beside a paused worker'
            assert c.p.poll() is None and len(left(tree)) == len(tree), f'it was ended: {c.p.poll()}'
            assert not endings(state), endings(state)
            assert said_kept(b, *tree[0], seen)['stopped']
            every(reversed(tree), signal.SIGCONT)
            out = c.wait('outcome', 30)
            assert out and out['turn'] == 't3' and out['result']['result'] == 'completed', out
            c.p.stdin.close()
            assert b.wait('opened', 20) and c.p.wait(5) == 0, c.p.poll()
        return run
    for again in (False, True):
        rested(route, body(again))


def k113_another_session(route):
    """An interrupt that comes from another session with the same native one and
    the same turn ends nobody, and the session it names is that of the record."""
    def frozen(a, following, state):
        [path] = pathlib.Path(state).glob('adapter-*.json')
        native = json.loads(path.read_text())['native']
        tree = [(str(a.p.pid), started_at(a.p.pid)), *below(a.p.pid)]
        stopped(tree)
        b, seen = Worker(route, state, 'h'), []
        try:
            b.send({**open_req(str(pathlib.Path(state).with_name('ws')), native), 'session': 's~2', 'recovering': ['t1']})
            b.send({'op': 'interrupt', 'turn': 't1'})
            assert b.wait('opened', 14, seen) is None, 'opened beside the worker of another session'
            assert a.p.poll() is None and len(left(tree)) == len(tree), f'it was ended: {a.p.poll()}'
            said_kept(b, *tree[0], seen)
        finally:
            b.p.kill()
            b.p.wait()
            every(reversed(tree), signal.SIGCONT)
    left_turn(route, 'Work [fixture:slow=60000,soak=session]', frozen)


def k113_unseen(route):
    """One that said it has a core and rests is not ended for silence, however
    long, also when for a moment nobody could read who it is."""
    def body(a, tree, following, state):
        at = state.parent / 'q.sock'
        real, said, door = asked_at(state, at), [], socket.socket(socket.AF_UNIX)
        door.bind(str(at))
        door.listen()

        def pass_on():
            while len(said) < 3:
                who, _ = door.accept()
                with who, socket.socket(socket.AF_UNIX) as to:
                    question = who.makefile().readline()
                    to.settimeout(1)
                    to.connect(real)
                    to.sendall(question.encode())
                    answer = to.makefile().readline()
                    said.append(json.loads(answer)['attached'])
                    who.sendall(answer.encode())
            door.close()
        asking = threading.Thread(target=pass_on, daemon=True)
        asking.start()
        b, seen = following(), []
        asking.join(20)
        assert said == [True] * 3, said
        path, _ = said_of(state)
        away = path.with_suffix('.away')
        path.rename(away)
        assert b.wait('open_failed', 15, seen), 'nobody is told'
        away.rename(path)
        # Longer than it took before.
        assert b.wait('opened', 40) is None, 'opened beside a healthy worker'
        assert a.p.poll() is None and len(left(tree)) == len(tree), f'it was ended: {a.p.poll()}'
        assert not endings(state), endings(state)
        a.p.stdin.close()
        assert b.wait('opened', 20) and a.p.wait(5) == 0, a.p.poll()
    rested(route, body)


def k113_silent(route):
    """A worker that answers nothing keeps its session: paused or hung, with a
    turn or at rest, with its core or without it. Who has it is said, and it
    goes on when it can."""
    def body(core, busy, hung):
        def run(a, tree, following, state):
            if busy:
                submit(a, 't2', 'Work [fixture:slow=4000]')
                time.sleep(1)
                tree = [tree[0], *below(a.p.pid)]
            stopped(tree if not hung else tree[:1])
            if not core:
                a.p.stdin.close()
            b, seen = following(), []
            assert b.wait('opened', 15, seen) is None, 'opened beside a silent worker'
            assert a.p.poll() is None and not endings(state), f'it was ended: {a.p.poll()}'
            assert said_kept(b, *tree[0], seen)['stopped']
            every(reversed(tree), signal.SIGCONT)
            if core:
                a.p.stdin.close()
            assert b.wait('opened', 25), 'did not open once it left'
            assert a.p.wait(5) >= 0, f'it was ended: {a.p.poll()}'
        return run
    for case in ((True, False, False), (True, True, False), (False, False, False), (False, True, True)):
        rested(route, body(*case))


def k22_copy():
    """#1893: on a copy of a state directory, wherever it is and however it was
    made, a worker neither ends what the record of the original names nor
    opens the session beside it: it says so, and opens once that is gone."""
    def body(a, following, state, where, linked):
        tree, state = below(a.p.pid), pathlib.Path(state)
        copy, original = state.with_name('copy'), state
        if where == 'in its place':
            original, copy = state.with_name('moved'), state
            state.rename(original)
        shutil.copytree(original, copy, ignore=lambda d, names: [n for n in names if n.endswith('.sock')],
                        copy_function=os.link if linked else shutil.copy2)
        native = json.loads(next(copy.glob('adapter-*.json')).read_text())['native']
        a.p.send_signal(signal.SIGSTOP)
        b = Worker('claude-agent-sdk', str(copy), 'h')
        try:
            b.send({**open_req(str(state.with_name('ws')), native), 'recovering': ['t1']})
            b.send({'op': 'interrupt', 'turn': 't1'})
            seen = []
            why = b.wait('open_failed', 10, seen)
            assert why and f'process {a.p.pid} (start {started_at(a.p.pid)})' in why['reason'], (why, a.p.pid)
            assert len(why['reason']) <= 200, 'the notice would cut it'
            assert b.wait('opened', 8, seen) is None, 'opened beside the original'
            assert [m.get('event') for m in seen].count('open_failed') == 1, seen
            assert a.p.poll() is None and left(tree) == [pid for pid, _ in tree], 'the original was touched'
            a.p.kill()
            a.p.wait()
            for pid in left(tree):
                os.kill(int(pid), signal.SIGKILL)
            assert b.wait('opened', 10), 'did not open once the original was gone'
        finally:
            b.close()
    for where in ('elsewhere', 'in its place'):
        for linked in (False, True):
            left_turn('claude-agent-sdk', 'Work [fixture:slow=60000,soak=copied]',
                      lambda *given, w=where, l=linked: body(*given, w, l))


def k22_earlier():
    """#1893: the record of an earlier release does not say where it was
    written. The harness shows it, by its log in this directory: it is ended.
    One that shows nothing goes on alone, and the session opens after it."""
    def body(a, following, state, shows):
        tree = below(a.p.pid)
        path, record = said_of(state)
        del record['place']
        if not shows:
            other = subprocess.Popen(['sleep', '6'])
            record['natives'] = [{**record['natives'][0], 'pid': other.pid, 'start': int(started_at(other.pid))}]
        a.p.kill()
        a.p.wait()
        path.write_text(json.dumps(record))
        started = time.time()
        b = following(['t1'])
        if shows:
            assert b.wait('opened', 10), 'did not open'
            assert not left(tree), f'opened beside the harness of an earlier release: {left(tree)}'
            time.sleep(5)
            assert not ends(state), 'the turn of a dead worker went on'
            return
        seen = []
        assert b.wait('opened', 15, seen), 'did not open by itself'
        assert time.time() - started > 5 and other.wait(1) == 0, f'opened beside it, or ended it: {other.poll()}'
        assert [m.get('event') for m in seen].count('open_failed') == 1, seen
    for shows in (True, False):
        left_turn('claude-agent-sdk', 'Work [fixture:slow=5000,soak=earlier,deaf]', lambda *given, s=shows: body(*given, s))


def reused(state):
    """The next harness that starts will have the number of another process by
    the time it is written down. That process, and the arguments for it."""
    file = pathlib.Path(state).with_name('reused-pid')
    other = subprocess.Popen(['sleep', '300'])
    file.write_text(str(other.pid))
    return other, file, ['--test-faults', '--option', f'reused-pid={file}']


def k22_reused():
    """A harness is known from its start: who has its number by the time it is
    written down never enters the record, and is not ended for it."""
    for route in ('codex', 'claude-sdk', 'claude-agent-sdk', 'acp-antigravity', 'acp-muse'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k22-'))
        state, ws = str(root / 'state'), root / 'ws'
        ws.mkdir()
        other, file, extra = reused(state)
        w = Worker(route, state, 'h', extra)
        try:
            w.send(open_req(str(ws)))
            native = w.wait('opened', 30)['native_session']
            runs(w, 't1', 'One')
            assert not file.exists(), f'{route}: no harness started'
            _, record = said_of(state)
            assert record['worker']['pid'] == w.p.pid, record
            assert other.pid not in [p['pid'] for p in record['natives']], f'{route}: somebody else is recorded'
            w.p.kill()
            w.p.wait()
            w = Worker(route, state, 'h')
            w.send(open_req(str(ws), native))
            assert w.wait('opened', 30), f'{route}: did not open again'
            assert other.poll() is None, f'{route}: ended somebody else'
        finally:
            w.close()
            other.kill()
            other.wait()
            shutil.rmtree(root, ignore_errors=True)


def k23():
    def body(w, state, ws, native):
        submit(w, 't1', 'Try [fixture:approval]')
        assert w.wait('outcome', 15), 'no outcome'
        said = [m['result'] for m in json.loads((pathlib.Path(state) / 'approval.json').read_text())]
        assert said == [{'decision': 'decline'}] * 2, said
    codex_turns(body)


def k98():
    """#BrainStorm, 2026-12-20: a subagent's thread speaks to its parent."""
    def body(w, state, ws, native):
        seen = []
        submit(w, 't1', 'Ask for a review [fixture:subagent,work_first=speak,tool_ms=50,reply=The parent answers]')
        got = (w.wait('outcome', 20, seen) or {}).get('result') or {}
        assert got.get('result') == 'completed', got
        assert answer(got) == ['The parent answers'], got
        said = [e['text'] for e in seen if e.get('event') in ('message', 'progress', 'late_text')]
        assert not [t for t in said if 'Subagent' in t], said
        assert 'Understood: Ask for a review' in said, said
        # The next turn is the session's own, untouched by the subagent's.
        submit(w, 't2', 'And now?')
        got = (w.wait('outcome', 20) or {}).get('result') or {}
        assert answer(got) and 'Subagent' not in json.dumps(got), got
    codex_turns(body)


def k24():
    for route in ('codex', 'claude-sdk', 'claude-agent-sdk', 'acp-muse'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k24-'))
        state, ws = str(root / 'state'), root / 'ws'
        ws.mkdir()
        a = Worker(route, state, 'h')
        b = None
        try:
            a.send(open_req(str(ws)))
            native = a.wait('opened', 30)['native_session']
            # The core dies with its commit: the tool is called after that.
            submit(a, 't1', 'Build [fixture:work_first=mute,slow=1500]')
            a.p.stdin.close()
            assert a.p.wait(15) == 0, f'{route}: {a.p.returncode}'
            b = Worker(route, state, 'h')
            b.send({**open_req(str(ws), native), 'recovering': ['t1']})
            got = b.wait('opened', 30)
            assert got and (got['recovered'][0]['outcome'] or {}).get('result') == 'completed', f'{route}: {got}'
            did = [e for p in pathlib.Path(state).glob('native-*.json') for e in json.loads(p.read_text()).get('effects', [])]
            assert did and did[0]['refusals'] == 0, f'{route}: {did}'
            assert not steers(state), f'{route}: {steers(state)}'
        finally:
            for w in (a, b):
                if w and w.p.poll() is None:
                    w.close()
            own_processes.end(state)
            shutil.rmtree(root, ignore_errors=True)


def k111(route):
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k111-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    w = Worker(route, state, route)

    def call(tool, **args):
        """As the helper of the harness does (bridge.rs)."""
        [path] = [*pathlib.Path(state).glob('b-*.sock')] or [*pathlib.Path(tempfile.gettempdir()).glob('daimon-adapter-b-*.sock')]
        to = socket.socket(socket.AF_UNIX)
        to.settimeout(15)
        to.connect(str(path))
        to.sendall(json.dumps({'kind': 'tool', 'tool': tool, 'args': args}).encode() + b'\n')
        return to

    def said(to):
        with to, to.makefile() as f:
            return json.loads(f.readline())
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        submit(w, 't1', 'Build [fixture:slow=5000]')
        assert w.wait('accepted', 10), 'not accepted'
        sent = call('report', commission='c1', state='done', text='Built')
        assert w.wait('controller_call', 10), 'the call was not sent'
        w.p.stdin.close()
        got = said(sent)
        assert got['ok'] is False and 'it may or may not have done this' in got['text'], got
        for tool, args in (('report', {'commission': 'c1', 'state': 'done', 'text': 'Built'}), ('history', {}), ('consult', {'to': 'Beta', 'question': 'go'})):
            got = said(call(tool, **args))
            assert got['ok'] is False and got['text'].startswith('this was not done: the connection with the core was lost'), (tool, got)
            assert all(w in got['text'] for w in ('until this turn ends', 'Do not try them again')), (tool, got)
        assert w.p.poll() is None, 'the turn had ended: this shows nothing'
        assert w.wait('controller_call', 1) is None, 'a later call was sent'
        assert w.p.wait(20) == 0, w.p.returncode
    finally:
        w.close()
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k25():
    def broken(a, state):
        """The core leaves, the journal cannot be written, the turn ends."""
        a.p.stdin.close()
        tmp = next(pathlib.Path(state).glob('adapter-*.json')).with_suffix('.tmp')
        end = time.time() + 10
        while not tmp.is_dir():
            try:
                tmp.mkdir()
            except FileExistsError:
                assert time.time() < end, 'the journal is never at rest'
        while not ends(state):
            assert time.time() < end, 'the turn did not end'
            time.sleep(0.05)
        time.sleep(1.5)
        return tmp

    text = 'Work [fixture:slow=1600,soak=journal,reply=The kept answer]'
    for route in ('codex', 'claude-sdk', 'claude-agent-sdk', 'acp-antigravity'):
        def restored(a, following, state, route=route):
            tmp = broken(a, state)
            assert a.p.poll() is None, f'{route}: left with the answer unwritten: {a.p.poll()}'
            b = following(['t1'])
            assert b.wait('opened', 1.5) is None, f'{route}: opened beside its owner'
            tmp.rmdir()
            got = b.wait('opened', 20)
            result = got and got['recovered'][0]['outcome']
            assert result and [p['text'] for p in result.get('parts', [])] == ['The kept answer'], f'{route}: {got}'
            assert a.p.wait(5) == 0 and len(ends(state)) == 1, f'{route}: {a.p.returncode}, {ends(state)}'
        left_turn(route, text, restored)

    def nobody_waits(a, following, state):
        """Nobody asks for that turn. Its answer is not lost for that."""
        tmp = broken(a, state)
        b, seen = following([]), []
        assert b.wait('opened', 14, seen) is None and a.p.poll() is None, f'the answer was given up: {a.p.poll()}'
        said_kept(b, a.p.pid, started_at(a.p.pid), seen)
        tmp.rmdir()
        assert b.wait('opened', 20) and a.p.wait(5) == 0, a.p.poll()
        assert 'The kept answer' in json.dumps(outcome_kept(state, 't1')), outcome_kept(state, 't1')
    left_turn('codex', text, nobody_waits)

    for route in ('codex', 'claude-agent-sdk'):
        def never(a, following, state, route=route):
            broken(a, state)
            assert a.p.poll() is None, f'{route}: left with the answer unwritten: {a.p.poll()}'
            b = following(['t1'], stop=True)
            assert b.wait('opened', 12), f'{route}: nobody can end the worker'
            assert a.p.wait(1) == 5, f'{route}: did not leave by itself: {a.p.returncode}'
            said = (pathlib.Path(state).parent / 'stderr.txt').read_text()
            assert 'journal: ' in said and 'is lost' in said, f'{route}: {said}'
        left_turn(route, text, never)


def outcome_kept(state, turn):
    [path] = pathlib.Path(state).glob('adapter-*.json')
    return next((t['outcome'] for t in json.loads(path.read_text())['turns'] if t['turn'] == turn), None)


def k25_another(route):
    """The interrupt of a turn comes late: whoever ran it has the answer of the
    next one, and cannot write it yet. That one is not given up for it, no more
    than without the interrupt."""
    def body(stop):
        def run(a, tree, following, state):
            submit(a, 't2', 'Work [fixture:slow=2500]')
            time.sleep(1)
            b = following(['t2'])
            if stop:
                b.send({'op': 'interrupt', 'turn': 't2'})
            time.sleep(0.5)
            b.p.send_signal(signal.SIGSTOP)
            out = a.wait('outcome', 30)
            assert out and out['turn'] == 't2' and out['result']['result'] == 'completed', out
            submit(a, 't3', 'More [fixture:slow=2500,soak=another,reply=The kept answer]')
            end = time.time() + 10
            while busy_with(state) != 't3':
                assert time.time() < end, busy_with(state)
                time.sleep(0.05)
            time.sleep(0.5)
            a.p.stdin.close()
            time.sleep(0.5)
            [path] = state.glob('adapter-*.json')
            tmp, end = path.with_suffix('.tmp'), time.time() + 15
            tmp.mkdir()
            while not ends(state):
                assert time.time() < end, 'the turn did not end'
                time.sleep(0.05)
            time.sleep(1)
            assert outcome_kept(state, 't3') is None, 'it was written'
            b.p.send_signal(signal.SIGCONT)
            assert b.wait('opened', 12) is None and a.p.poll() is None, f'the answer of t3 was given up: {a.p.poll()}'
            tmp.rmdir()
            got = b.wait('opened', 20)
            assert got and got['recovered'][0]['outcome']['result'] == 'completed', got
            assert a.p.wait(5) == 0, a.p.poll()
            assert 'The kept answer' in json.dumps(outcome_kept(state, 't3')), outcome_kept(state, 't3')
        return run
    for stop in (True, False):
        rested(route, body(stop))


def k25_unheard(route):
    """Whoever waits heard the worker say that it has no core, and hears nothing
    more: before its answer could not be written, or after. It keeps the only copy
    of that answer and is not ended for its silence."""
    def body(when):
        def run(a, following, state):
            state = pathlib.Path(state)
            path, record = said_of(state)
            [journal] = state.glob('adapter-*.json')
            tmp, door = journal.with_suffix('.tmp'), pathlib.Path(record['socket'])
            a.p.stdin.close()
            b, seen = following([]), []
            time.sleep(1)
            if when == 'before':
                door.rename(door.with_suffix('.away'))
            end = time.time() + 15
            while not tmp.is_dir():
                with contextlib.suppress(FileExistsError):
                    tmp.mkdir()
                assert time.time() < end, 'the journal is never at rest'
            while not ends(state):
                assert time.time() < end, 'the turn did not end'
                time.sleep(0.05)
            time.sleep(1.5)
            assert outcome_kept(state, 't1') is None, 'it was written'
            if when == 'after':
                door.rename(door.with_suffix('.away'))
            assert b.wait('opened', 14, seen) is None and a.p.poll() is None, f'the answer was given up: {a.p.poll()}'
            assert not endings(state), endings(state)
            said_kept(b, a.p.pid, started_at(a.p.pid), seen)
            if when == 'after':
                b.p.kill()
                b.p.wait()
                every([(a.p.pid, None)], signal.SIGSTOP)
                b = following([])
                assert said_kept(b, a.p.pid, started_at(a.p.pid))['stopped']
                every([(a.p.pid, None)], signal.SIGCONT)
            tmp.rmdir()
            assert b.wait('opened', 20) and a.p.wait(5) == 0, a.p.poll()
            assert 'The kept answer' in json.dumps(outcome_kept(state, 't1')), outcome_kept(state, 't1')
        return run
    for when in ('before', 'after', 'never'):
        left_turn(route, 'Work [fixture:slow=2500,soak=journal,deaf,reply=The kept answer]', body(when))


def k25_short():
    """A worker that can write only the start of what names it, and nothing
    of its journal, is still found by the next one."""
    def short(a, following, state, waits):
        record = json.loads(next(pathlib.Path(state).glob('adapter-*.owner')).read_text())
        size = len(json.dumps({**record, 'natives': []}, separators=(',', ':'))) + 8
        assert a.wait('outcome', 20), 'the turn did not end'
        a.close()

        def limit():
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (size, resource.getrlimit(resource.RLIMIT_FSIZE)[1]))
        b = following(['t1'], before=limit)
        assert b.wait('opened', 20), 'the limited worker did not open'
        b.p.stdin.close()
        c = following(['t1'] if waits else [], stop=waits)
        assert c.wait('opened', 12), f'nobody can end the worker (waits: {waits})'
        assert b.p.wait(1) == 5, f'it did not leave by itself: {b.p.returncode}'

    for waits in (True, False):
        left_turn('codex', 'Work [fixture:slow=300,soak=journal]',
                  lambda a, following, state, waits=waits: short(a, following, state, waits))


class Agy:
    """One adapter of the route with its state, and what its agent recorded."""

    def __init__(self, extra=(), route='acp-antigravity'):
        self.route, self.extra = route, extra
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='kit-agy-'))
        self.state, self.ws = self.root / 'state', self.root / 'ws'
        self.ws.mkdir()
        self.seen, self.w, self.outputs = [], None, None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.w:
            self.w.close()
        shutil.rmtree(self.root, ignore_errors=True)

    def open(self, native=None, extra=None, recovering=(), then=()):
        if self.w:
            self.w.close()
        with open(self.root / 'stderr', 'a') as err:
            self.w = Worker(self.route, str(self.state), 'h', self.extra if extra is None else extra, err)
        asked = {**open_req(str(self.ws), native), 'recovering': list(recovering)}
        if self.outputs:
            asked['config']['outputs'] = str(self.outputs)
        self.w.send(asked)
        for request in then:
            self.w.send(request)
        got = []
        end = time.time() + 20
        while time.time() < end and not any(e['event'] in ('opened', 'open_failed') for e in got):
            self.w.wait('opened', 0.2, got)
        self.seen += got
        return next(e for e in got if e['event'] in ('opened', 'open_failed'))

    def submit(self, tid, text, attachments=(), author='human:1', place='room'):
        prepare, commit = turn(tid, text)
        prepare['inputs'][0].update(attachments=list(attachments), author=author, place=place)
        self.w.send(prepare)
        self.w.send(commit)

    def outcome(self, tid, timeout=20):
        end = time.time() + timeout
        while time.time() < end:
            got = self.w.wait('outcome', 0.2, self.seen)
            if got and got['turn'] == tid:
                return got['result']
        raise AssertionError(f'no outcome of {tid}: {self.seen}')

    def run(self, tid, text, attachments=(), **asked):
        self.submit(tid, text, attachments, **asked)
        return self.outcome(tid)

    def answers(self, tid, **asked):
        return bool(answer(self.run(tid, 'A question', **asked)))

    def watch(self, seconds):
        self.w.wait('never', seconds, self.seen)

    def until(self, what, fn):
        end = time.time() + 20
        while not fn():
            assert time.time() < end, f'not {what}: {self.seen}'
            time.sleep(0.02)

    def late(self):
        return [(e.get('turn'), e['text']) for e in self.seen if e['event'] == 'late_text']

    def record(self):
        return json.loads(next(self.state.glob('native-*.json')).read_text())


def answer(result):
    return [p['text'] for p in result.get('parts', [])]


def k31():
    with Agy() as a:
        servers = [*listed(a.root), {'name': 'elsewhere', 'command': sys.executable, 'harnesses': ['claude']}]
        servers[0]['harnesses'] = ['antigravity']
        a.extra = ['--mcp-servers', owner_list(a.root, servers), '--env', f'HOME={a.root}']
        native = a.open()['native_session']
        a.run('t1', 'Work [fixture:asks=daimon/goal_get+good/digest+good/other+elsewhere/x]')
        yes, no = ['allow_once'] * 2, ['reject_once'] * 2
        assert a.record()['asked'] == {'run_command': 'allow_once', 'malformed': 'reject_once', 'daimon/goal_get': yes,
                                       'good/digest': yes, 'good/other': no, 'elsewhere/x': no}, a.record()['asked']
        given = ['daimon', 'good', 'leaky', 'plain', 'remote']
        # agy keeps its default customizations (its skills, its swarm plugin).
        assert a.record()['argv'] == [], a.record()['argv']
        a.w.send({'op': 'relocate', 'workspace': str(a.ws)})
        assert a.w.wait('relocated', 10), 'not relocated'
        a.open(native)
        assert [(m, names) for m, _, names in a.record()['opened']] == [
            ('session/new', given), ('session/load', given), ('session/load', given)], a.record()['opened']
        report = {s['name']: s['state'] for s in json.loads((a.state / 'mcp-servers.json').read_text())['servers']}
        assert report['good'] == 'configured' and report['exposed'] == 'left_out' and report['elsewhere'] == 'not_selected', report
        own = a.ws / '.agents' / 'mcp_config.json'
        own.parent.mkdir()
        own.write_text('{"mcpServers": {"mine": {"command": "true"}}}')
        refused = a.open(native)
        assert str(own) in refused.get('reason', ''), refused
        # Without a list the agent runs as it is configured, and asks in vain.
        assert a.open(native, [])['event'] == 'opened'
        a.run('t2', 'Work [fixture:asks=mine/x]')
        assert a.record()['asked']['mine/x'] == yes, a.record()['asked']


def k31_customizations():
    """`customizations=none` turns agy's default customizations off, with a
    list or without one; another value refuses the start."""
    with Agy() as a:
        listed_none = ['--mcp-servers', owner_list(a.root, []), '--env', f'HOME={a.root}']
        off = ['--include-default-customizations=false']
        for extra in (listed_none, []):
            for value, argv in (('none', off), ('default', [])):
                for old in a.state.glob('native-*.json'):
                    old.unlink()
                assert a.open(None, [*extra, '--option', f'customizations={value}'])['event'] == 'opened'
                assert a.record()['argv'] == argv, (value, a.record()['argv'])
        refused = a.open(None, ['--option', 'customizations=off'])
        assert refused['event'] == 'open_failed' and 'customizations' in refused.get('reason', ''), refused


def k31_early():
    """What the agent asks before its session is set up gets no grant."""
    with Agy(['--native-arg', '--asks-early']) as a:
        listed_none = ['--mcp-servers', owner_list(a.root, []), '--env', f'HOME={a.root}', *a.extra]
        for extra in (listed_none, a.extra):
            no = ['reject_once'] * 2
            native = a.open(None, extra)['native_session']
            assert a.record()['early'] == [['initialize', *no], ['session/new', *no]], a.record()['early']
            a.open(native, extra)
            assert a.record()['early'] == [['initialize', *no], ['session/load', *no]], a.record()['early']
            own_processes.end(a.state, pair='agy')
            time.sleep(0.5)
            a.run('t1', 'After its process died [fixture:asks=unlisted/other]')
            assert a.record()['early'] == [['initialize', *no], ['session/load', *no]], a.record()['early']
            then = [['reject_once'] * 2, ['allow_once'] * 2][extra is a.extra]
            assert a.record()['asked'] == {'run_command': 'allow_once', 'malformed': then[0], 'unlisted/other': then}, a.record()['asked']
            for old in a.state.glob('native-*.json'):
                old.unlink()


def k26():
    with Agy() as a:
        native = a.open()['native_session']
        a.run('t1', 'Hello')
        a.w.send({'op': 'relocate', 'workspace': str(a.ws)})
        assert a.w.wait('relocated', 10), 'not relocated'
        own_processes.end(a.state, pair='agy')
        time.sleep(0.5)
        a.run('t2', 'After its process died')
        a.open(native)
        a.run('t3', 'After a restart')
        r = a.record()
        assert [(m, own(who)) for m, who, _ in r['opened']] == [('session/new', 'k@body'), *[('session/load', 'k@body')] * 3], r['opened']
        assert len(r['history']) == 3 and not [h for h in r['history'] if 'k@body' in h['text']], r['history']
    with Agy(['--native-arg', '--no-append']) as a:
        refused = a.open()
        assert 'system rank' in refused.get('reason', ''), refused


def k27():
    chosen = ['--option', 'model=gemini-4-carbon', '--option', 'effort=high']
    with Agy(chosen) as a:
        native = a.open()['native_session']
        a.run('t1', 'Hello')
        own_processes.end(a.state, pair='agy')
        time.sleep(0.5)
        a.run('t2', 'After its process died')
        a.open(native, ['--option', 'model=gemini-4-neon', '--option', 'effort=low'])
        a.run('t3', 'With another choice')
        used = [(p['config']['model'], p['config']['thought_level']) for p in a.record()['prompts']]
        assert used == [('gemini-4-carbon', 'high')] * 2 + [('gemini-4-neon', 'low')], used
        refused = a.open(native, ['--option', 'model=no-such'])
        assert 'model no-such' in refused.get('reason', ''), refused
        # As `agy models` names them: the model and its effort at once.
        a.open(native, ['--option', 'model=gemini-4-carbon-low'])
        a.run('t4', 'Named by agy models')
        last = a.record()['prompts'][-1]['config']
        assert (last['model'], last['thought_level']) == ('gemini-4-carbon', 'low'), last
        refused = a.open(native, ['--option', 'model=gemini-4-neon-high', '--option', 'effort=low'])
        assert 'names effort high' in refused.get('reason', ''), refused


def k87():
    def steered(a, attempt):
        return [e['ack'] for e in a.seen if e.get('event') == 'steered' and e['attempt'] == attempt]

    for steps in (0, 1, 2):
        for empty in (False, True):
            with Agy() as a:
                a.extra = ['--env', f'HOME={a.root}']
                hold = a.root / 'hold-work'
                hold.touch()  # it works until the test has the ack, however slow the machine is
                a.open()
                case = (steps, empty)
                more = [f'step_words={steps}'] * bool(steps) + ['reply_empty'] * empty
                a.submit('t1', f'Job [fixture:{",".join(more)}]' if more else 'Job')
                a.until('at work', (a.root / 'at-work').exists)
                if steps:  # it accepts only with its first text
                    assert a.w.wait('accepted', 20, a.seen), (case, a.seen)
                a.w.send(steer('t1', 'a-s', 'Include the cost please'))
                a.w.wait('steered', 20, a.seen)
                assert steered(a, 'a-s') == ['declined'], (case, a.seen)
                assert not [e for e in a.seen if e['event'] == 'outcome'], (case, a.seen)
                hold.unlink()
                got = a.outcome('t1')
                said = [p for p in answer(got) if p.startswith('Understood')]
                assert len(said) == steps and bool(answer(got)) == (steps > 0 or not empty), (case, got)
                assert len(a.record()['prompts']) == 1, 'a prompt reached agy while it worked'
                assert 'Include the cost' in answer(a.run('t2', 'Include the cost please'))[0], a.seen


def k90():
    with Agy() as a:
        a.open()
        a.submit('t1', 'Job [fixture:quiet_start=800,step_words=1,slow=1500]')
        a.w.send({'op': 'interrupt_at_rest', 'turn': 't1'})
        got = a.outcome('t1')
        cancels = a.record().get('cancels', [])
        assert 'before_work' not in cancels, (cancels, got)
        # At rest once it works on it: stopped then, nothing cut.
        assert cancels == ['at_work'] and got['result'] == 'interrupted', (cancels, got)


def k91():
    with Agy() as a:
        a.open()
        assert answer(a.run('t1', 'Hello [fixture:own_daemon=1]')), a.seen
        end = time.time() + 10
        while time.time() < end and a.record().get('own_daemon') is None:
            time.sleep(0.05)
        assert a.record().get('own_daemon') == 'allow_once', a.record()
        a.submit('t2', 'Job [fixture:quiet_start=200,step_words=1,slow=1500]')
        a.w.send({'op': 'interrupt_at_rest', 'turn': 't2'})
        got = a.outcome('t2')
        # Not at rest: the daemon would end with a cancel.
        assert a.record().get('cancels', []) == [] and got['result'] == 'completed', (a.record().get('cancels'), got)


def k88():
    for case in ('slow', 'slow_lost', 'lost_then_slow'):
        with Agy() as a:
            host = a.root / 'registry.toml'

            def family(model):
                host.write_text(f'schema = "daimon.model-registry/v1"\n[families."google:kit"]\nmodel = "{model}"\n')
            family('gemini-4-neon-high')
            a.extra = ['--option', 'model=google:kit', '--option', f'model-registry={host}']
            a.open()
            got = a.run('t1', 'Remind me [fixture:background=500,wake_text=Time is up]')
            assert got['result'] == 'completed', (case, got)
            family('gemini-4-neon-low')
            if case == 'lost_then_slow':
                (a.state / 'config-answer-lost-once').touch()
                assert a.run('t2', 'Another thing')['result'] == 'refused_before_work', (case, a.seen)
                family('gemini-4-neon-high')
                (a.state / 'config-answer-slow-once').write_text('1.35')
                tid = 't3'
            else:
                (a.state / 'config-answer-slow-once').write_text('1.35')
                if case == 'slow_lost':
                    (a.state / 'config-answer-lost-once').touch()
                tid = 't2'
            a.submit(tid, 'Another thing')  # prepare and commit at once
            got = a.outcome(tid)
            want = 'refused_before_work' if case == 'slow_lost' else 'completed'
            assert got['result'] == want, (case, got)
            end = time.time() + 5
            while len(a.late()) < 2 and time.time() < end:
                a.watch(0.2)
            a.watch(1)
            assert a.late() == [('t1', 'Looking'), ('t1', 'Time is up')], (case, a.late(), a.seen)

    # The agent dies while the setter waits, after t1's work reported.
    for case in ('at_once', 'later', 'own_report'):
        with Agy() as a:
            host = a.root / 'registry.toml'
            host.write_text('schema = "daimon.model-registry/v1"\n[families."google:kit"]\nmodel = "gemini-4-neon-high"\n')
            a.extra = ['--option', 'model=google:kit', '--option', f'model-registry={host}']
            a.open()
            assert a.run('t1', 'Remind me [fixture:background=500,wake_text=Time is up]')['result'] == 'completed', (case, a.seen)
            host.write_text('schema = "daimon.model-registry/v1"\n[families."google:kit"]\nmodel = "gemini-4-neon-low"\n')
            (a.state / 'config-answer-slow-once').write_text('1.35')
            (a.state / 'config-exit-once').touch()
            assert a.run('t2', 'Another thing')['result'] == 'refused_before_work', (case, a.seen)
            if case == 'later':
                a.watch(4)
            text = 'Last [fixture:background=500,wake_text=Fresh report]' if case == 'own_report' else 'Last'
            assert a.run('t3', text)['result'] == 'completed', (case, a.seen)
            want = [('t1', 'Looking'), ('t1', 'Time is up')]
            if case == 'own_report':
                want += [('t3', 'Looking'), ('t3', 'Fresh report')]
            end = time.time() + 6
            while len(a.late()) < len(want) and time.time() < end:
                a.watch(0.2)
            a.watch(1)
            assert a.late() == want, (case, a.late(), a.seen)


def k86():
    with Agy() as a:
        a.open()
        a.submit('t1', 'Long job [fixture:step_words,slow=2500]')
        said = a.w.wait('message', 2, a.seen)
        assert said and said['text'].startswith('Understood: ') and 'Long job' in said['text'], a.seen
        assert not [e for e in a.seen if e.get('event') == 'outcome'], 'held until the end'
        assert answer(a.outcome('t1')), a.seen


def k28():
    with Agy() as a:
        native = a.open()['native_session']
        # The next person's message comes while the agent works on its own.
        first = a.run('t1', 'Remind me [fixture:background=300,wake_slow=1200,wake_text=Time is up]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        second = a.run('t2', 'Another thing')
        assert a.late() == [('t1', 'Looking'), ('t1', 'Time is up')], a.late()
        for text, got in (('Remind me', first), ('Another thing', second)):
            assert len(answer(got)) == 1 and f'Reply: human:1: {text}' in answer(got)[0], got
        assert [p['joined'] for p in a.record()['prompts']] == [False, False], 'the prompt went into the agent\'s own turn'

        # A second turn with a tool: whose report it is, nobody knows.
        a.seen.clear()
        a.run('t3', 'Also this [fixture:background=200,wake_text=Whose]')
        a.watch(4.5)  # a message is whole once nothing follows it for a while
        assert a.late() == [(None, 'Looking'), (None, 'Whose')], a.late()

        # An interrupt takes a waiting prompt back, and stops the agent's turn.
        a.seen.clear()
        a.run('t4', 'Again [fixture:background=200,wake_slow=20000]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        a.submit('t5', 'Never mind')
        time.sleep(0.5)
        a.w.send({'op': 'interrupt', 'turn': 't5'})
        assert a.outcome('t5', 5)['result'] == 'interrupted', a.seen
        time.sleep(0.5)  # the cancelled tool reports its end, which is no new turn
        a.submit('t6', 'Go on')
        a.outcome('t6', 5)
        assert not [h for h in a.record()['history'] if 'Never mind' in h['text']], a.record()['history']

        # After a restart only a new turn can have started what wakes it.
        a.open(native)
        a.watch(0.5)  # what the journal kept is told again
        a.seen.clear()
        a.run('t7', 'Last [fixture:background=200,wake_text=Unknown]')
        a.watch(4.5)
        assert a.late() == [('t7', 'Looking'), ('t7', 'Unknown')], a.late()

    with Agy() as a:
        # The agent dies in its own turn, with a prompt waiting: not sent, said so.
        a.open()
        a.run('t1', 'Remind me [fixture:background=200,wake_slow=20000]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        a.submit('t2', 'Another thing')
        time.sleep(0.5)
        own_processes.end(a.state, pair='agy')
        assert a.outcome('t2') == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, a.seen
        assert 'Reply' in answer(a.run('t3', 'Another thing'))[0] and a.late() == [('t1', 'Looking')], a.late()

    with Agy(route='acp-goose') as a:
        a.open()
        a.run('t1', 'Hello [fixture:background=200]')
        a.watch(1)
        assert a.late() == [], a.late()


def k28_cut():
    with Agy() as a:
        native = a.open()['native_session']
        a.run('t1', 'Remind me [fixture:background=200,wake_text=Cut,wake_stall]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        time.sleep(0.5)  # 'Cut' is on its way: no more of it comes
        a.w.p.stdin.close()
        a.w.p.wait(15)
        a.seen.clear()
        a.open(native)
        a.watch(0.5)
        assert a.late() == [('t1', 'Looking'), ('t1', 'Cut')], a.late()


def k28_private():
    """A daemon of one asker reports while another one's prompt is open: nobody
    can tell the report from the answer, so both are kept. The one whose daemon
    it is gets an answer, in the same place only."""
    for asker in ({}, {'author': 'module:alert', 'place': 'internal'}):
        with Agy() as a:
            a.open()
            a.run('t1', 'My alarm [fixture:background=350,wake_text=PRIVATE_A]', **asker)
            got = a.run('t2', 'Other request [fixture:slow=1800]', author='human:2')
            told = json.dumps([e for e in a.seen if e['event'] != 'late_text'])
            assert got['result'] == 'completed' and answer(got) == [] and 'PRIVATE_A' not in told, (got, told)
            assert (None, 'PRIVATE_A') in a.late() and {t for t, _ in a.late()} == {None}, a.late()
            assert any('Reply: human:2: Other request' in text for _, text in a.late()), a.late()

    with Agy() as a:
        a.open()
        a.run('t1', 'My alarm [fixture:background=600000]')
        for round in ('a', 'b'):  # and after a move that would end the daemon
            assert a.answers(round + '1'), 'the one whose daemon it is has no answer'
            assert not a.answers(round + '2', author='human:2'), 'answered to another person'
            assert not a.answers(round + '3', place='elsewhere'), 'answered in another place'
            assert not a.answers(round + '4', place=None), 'answered to who knows where'
            assert not a.answers(round + '5', author='module:alert', place='internal'), 'given to a module'
            a.w.send({'op': 'relocate', 'workspace': str(a.root)})
            failed = a.w.wait('relocate_failed', 10)
            assert failed and 'would end what still runs' in failed['reason'], failed
        a.run('t2', 'Mine too [fixture:background=600000]', author='human:2')
        assert not a.answers('t3') and not a.answers('t4', author='human:2'), 'two have a daemon'


def k28_restarted():
    """Whatever worked in the background ended with the agent's process: after
    a restart, and after either of them dies, everybody is answered."""
    def restart(a, native):
        a.open(native)

    def worker_dies(a, native):
        a.submit('t2', 'More [fixture:slow=5000,background=600000]', author='module:alert', place='internal')
        time.sleep(0.7)
        a.w.p.kill()
        a.w.p.wait(5)
        a.open(native)

    def agent_dies(a, native):
        own_processes.end(a.state, pair='agy')
        time.sleep(0.5)

    for then in (restart, worker_dies, agent_dies):
        with Agy() as a:
            native = a.open()['native_session']
            a.run('t1', 'My alarm [fixture:background=600000]')
            assert not a.answers('b1', author='human:2'), 'answered while the daemon may report'
            then(a, native)
            assert a.answers('b2', author='human:2') and a.answers('b3', author='module:alert', place='internal'), then.__name__
            assert a.answers('b4'), then.__name__


def k28_answered():
    """What ended with its turn leaves no doubt: whoever asks next is answered."""
    others = {'request': {'author': 'module:session_request o-1 from Other', 'place': 'internal'},
              'alert': {'author': 'module:alert', 'place': 'internal'},
              'person': {'author': 'human:2'}, 'place': {'place': 'elsewhere'}}
    with Agy() as a:
        native = a.open()['native_session']
        for n, work in enumerate(('work_first=mute', 'awaits=300', 'asks=any/tool')):
            got = a.run(f't{n}', f'Build it [fixture:{work}]')
            assert 'Reply: human:1: Build it' in answer(got)[-1], got
            assert ('Background report' in answer(got)) == ('awaits' in work), got
            for who, asked in others.items():
                assert a.answers(f't{n}-{who}', **asked), f'{who} has no answer after {work}'
        a.open(native)
        assert a.answers('t3', author='human:2'), 'no answer after a restart'
        # No tool ran: nothing is left.
        assert a.run('t4', 'Hello [fixture:quota_after_work=thought]')['result'] != 'completed'
        assert a.answers('t5', author='human:2'), 'no answer after a failure without tools'
        assert a.late() == [], a.late()


def k28_failed():
    """A turn that fails may leave its work running. The agent ends the next
    prompt only when all of that is over."""
    with Agy() as a:
        a.open()
        assert a.run('t1', 'Build it [fixture:quota_after_work=tool]')['result'] != 'completed', a.seen
        assert not a.answers('t2', author='human:2'), 'answered while the work may go on'
        assert a.answers('t3', author='human:2'), 'no answer once it is over'


def k28_gap():
    """A message of the agent's own goes on after a silence, when the next
    prompt is open already: it stays with its turn."""
    with Agy() as a:
        a.open()
        a.run('t1', 'My alarm [fixture:background=200,wake_gap=4500,wake_text=PRIVATE_A]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        got = a.run('t2', 'Another thing [fixture:slow=3000]')
        assert len(answer(got)) == 1 and 'Another thing' in answer(got)[0] and 'VATE_A' not in answer(got)[0], got
        assert a.late() == [('t1', 'Looking'), ('t1', 'PRI'), ('t1', 'VATE_A')], a.late()


def k28_kept():
    """The core dies with a prompt waiting for the agent's own turn."""
    def left(a, native, tid, text, then=()):
        a.submit(tid, text)
        time.sleep(0.5)
        owner, a.w = a.w, None
        try:
            owner.p.stdin.close()
            a.seen.clear()
            got = a.open(native, recovering=[tid], then=then)
            assert owner.p.wait(1) == 0, 'the owner did not leave by itself'
        finally:
            owner.close()
        a.watch(0.5)
        return got['recovered'][0]['outcome']

    with Agy() as a:
        native = a.open()['native_session']
        a.run('t1', 'Remind me [fixture:background=200,wake_slow=2500,wake_text=Time is up]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        got = left(a, native, 't2', 'Another thing')
        assert got and got['result'] == 'completed' and 'Another thing' in answer(got)[0], got
        assert a.late() == [('t1', 'Looking'), ('t1', 'Time is up')], a.late()
        assert [p['joined'] for p in a.record()['prompts']] == [False, False], 'the prompt went into the agent\'s own turn'

        a.run('t3', 'Again [fixture:background=200,wake_slow=20000]')
        assert a.w.wait('late_text', 10, a.seen), 'nothing published'
        got = left(a, native, 't4', 'Never mind', [{'op': 'interrupt', 'turn': 't4'}])
        assert got and got['result'] == 'interrupted', got
        assert not [h for h in a.record()['history'] if 'Never mind' in h['text']], a.record()['history']


def k29():
    soon, later = int(time.time()) + 3600, int(time.time()) + 7200
    def utc(t):
        return time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(t))
    with Agy() as a:
        a.open()
        (a.state / 'usage.json').write_text(json.dumps({'status': 'SUCCESS', 'command': {'name': 'usage', 'data': {'groups': [
            {'description': 'Models within this group: Gemini 4 Neon, Gemini 4 Carbon',
             'buckets': [{'remaining_fraction': 0, 'reset_time': utc(later)}, {'remaining_fraction': 0.4, 'reset_time': utc(soon)}]},
            {'description': 'Models within this group: Other', 'buckets': [{'remaining_fraction': 0, 'reset_time': utc(soon)}]}]}}}))
        quota = {'result': 'refused_before_work', 'reason': 'quota'}
        assert a.run('t1', 'A [fixture:quota_once]') == {**quota, 'reset': later * 1000}, a.seen
        said = f'You have exhausted your quota on this model. It resets at {utc(soon)}.'
        assert a.run('t2', f'B [fixture:refuse={said}]') == {**quota, 'reset': soon * 1000}, a.seen
        (a.state / 'usage.json').unlink()
        assert a.run('t3', 'C [fixture:quota_once]') == {**quota, 'reset': None}, a.seen
        for tid, how in (('t4', 'quota_after_work'), ('t5', 'quota_after_work=thought')):
            got = a.run(tid, f'{tid} [fixture:{how}]')
            assert got['result'] == 'interrupted' and got['cause']['cause'] == 'quota_after_work', got
        assert a.run('t6', 'D [fixture:refuse=Rate limit reached (429)]') == {'result': 'uncertain'}, a.seen
        quoted = f'The log says: {said}'
        assert a.run('t7', f'E [fixture:refuse={quoted}]') == {'result': 'uncertain'}, a.seen
        # It may have run the command it was allowed.
        got = a.run('t8', 'F [fixture:asked_quota]')
        assert got['result'] == 'interrupted' and got['cause']['cause'] == 'quota_after_work', got


class Accounts(Agy):
    """Antigravity with the owner's accounts: each a HOME with its quota."""

    def __init__(self, names=('one', 'two', 'three'), extra=()):
        super().__init__()
        self.names = names
        self.extra = ['--env', f'HOME={self.root}', *extra]
        for n in names:
            self.extra += ['--option', f'account={n}={self.home(n)}']
            (self.home(n) / '.gemini' / 'antigravity-cli').mkdir(parents=True)
            self.settings(n, useG1Credits=False)
            self.usage(n, 0.5)
        self.extra += ['--option', 'model=gemini-4-neon']

    def home(self, name):
        return self.root / 'accounts' / name

    def settings(self, name, **values):
        (self.home(name) / '.gemini' / 'antigravity-cli' / 'settings.json').write_text(json.dumps(values))

    def usage(self, name, left, reset=None, **others):
        at = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(reset or time.time() + 3600))
        (self.home(name) / 'usage.json').write_text(json.dumps({'status': 'SUCCESS', 'command': {'name': 'usage', 'data': {'groups': [
            {'description': f'Models within this group: Gemini 4 {model}', 'buckets': [{'remaining_fraction': some, 'reset_time': at}]}
            for model, some in {'Neon': left, **others}.items()]}}}))

    @contextlib.contextmanager
    def held(self, name, what):
        """While the account is at this step (`usage`, `load`) and waits."""
        hold = self.home(name) / f'hold-{what}'
        hold.touch()
        yield lambda: self.until(f'{name} at {what}', (self.home(name) / f'at-{what}').exists)
        self.watch(0.3)  # what was sent meanwhile has arrived
        hold.unlink()

    def limit(self, name, **error):
        (self.home(name) / 'limit').write_text(json.dumps(error or {'code': -32000, 'message': 'You have exhausted your quota on this model.'}))

    def ran(self):
        return [pathlib.Path(p['home']).name for p in self.record()['prompts']]


def k85():
    later, soon = int(time.time()) + 7200, int(time.time()) + 3600
    picture = b'\x89PNG not really'
    digest = hashlib.sha256(picture).hexdigest()
    with Accounts() as a:
        originals = a.root / 'originals'
        originals.mkdir()
        (originals / digest).write_bytes(picture)
        a.extra += ['--option', f'attachments={originals}', '--env', 'GEMINI_API_KEY=x']
        native = a.open()['native_session']
        assert a.answers('t1') and a.ran() == ['one'], (a.ran(), a.seen)
        # Refused before any activity: the same prompt, once, on the next one.
        a.limit('one')
        a.limit('two', code=429, message='Too many requests')
        shown = [{'name': 'p.png', 'media_type': 'image/png', 'bytes': len(picture), 'digest': 'sha256:' + digest}]
        assert answer(a.run('t2', 'Look', shown)), a.seen
        r = a.record()
        assert a.ran() == ['one', 'one', 'two', 'three'] and len(r['history']) == 2, (a.ran(), r['history'])
        assert [len(p['images']) for p in r['prompts']] == [0, 1, 1, 1] and not any(p['paid'] for p in r['prompts']), r['prompts']
        assert [m for m, *_ in r['opened']] == ['session/new', 'session/load', 'session/load'], r['opened']
        assert [e['event'] for e in a.seen].count('outcome') == 2, a.seen
        # What refused is not asked again, also before it is.
        assert a.answers('t3') and a.ran()[-1] == 'three' and len(a.ran()) == 5, a.ran()
        # After activity nothing runs again; none is left for the next turn.
        for n, reset in (('one', later), ('two', later), ('three', soon)):
            a.usage(n, 0, reset)
        got = a.run('t4', 'Work [fixture:quota_after_work]')
        assert got['result'] == 'interrupted' and got['cause']['cause'] == 'quota_after_work' and len(a.ran()) == 6, got
        a.open(native)
        assert a.run('t5', 'More') == {'result': 'refused_before_work', 'reason': 'quota', 'reset': soon * 1000}, a.seen
        assert len(a.ran()) == 6, a.ran()
    with Accounts(('one', 'two')) as a:
        a.open()
        a.run('t1', 'Work [fixture:quota_after_work]')
        assert a.answers('t2') and a.ran() == ['one', 'two'], a.ran()
    with Accounts(('one', 'two')) as a:
        # The last one refuses too: its turn is, with the earliest reset.
        a.open()
        for n, reset in (('one', soon), ('two', later)):
            a.limit(n)
            a.usage(n, 0.5, reset)
        a.w.send(turn('t0', 'x')[0])  # its quota is read before it is gone
        assert a.w.wait('prepared', 10), 'not prepared'
        for n, reset in (('one', soon), ('two', later)):
            a.usage(n, 0, reset)
        a.w.send(turn('t0', 'x')[1])
        assert a.outcome('t0') == {'result': 'refused_before_work', 'reason': 'quota', 'reset': soon * 1000}, a.seen


def k85_stays():
    """Another account is another process: work in the background would end."""
    with Accounts(('one', 'two')) as a:
        a.open()
        assert a.run('t1', 'Work [fixture:background=60000]')['result'] == 'completed'
        a.limit('one')
        assert a.run('t2', 'More')['reason'] == 'quota' and a.ran() == ['one', 'one'], a.ran()
        assert a.run('t3', 'More')['reason'] == 'quota' and a.ran() == ['one', 'one'], a.ran()


def k85_stopped():
    """A Stop on its way while the account changes: the prompt runs nowhere."""
    with Accounts(('one', 'two')) as a:
        a.open()
        a.run('t1', 'First')
        [(agent, _)] = below(a.w.p.pid)
        os.kill(int(agent), signal.SIGSTOP)
        a.limit('one')
        a.submit('t2', 'Second')
        a.watch(0.5)
        a.w.send({'op': 'interrupt', 'turn': 't2'})
        a.watch(0.5)
        os.kill(int(agent), signal.SIGCONT)
        assert a.outcome('t2')['result'] == 'interrupted' and a.ran() == ['one', 'one'], (a.ran(), a.seen)
    for what in ('usage', 'load'):
        with Accounts(('one', 'two')) as a:
            a.open()
            a.run('t1', 'First')
            a.limit('one')
            with a.held('two', what) as there:
                a.submit('t2', 'Second')
                there()
                a.w.send({'op': 'interrupt', 'turn': 't2'})
            assert a.outcome('t2')['result'] == 'interrupted' and a.ran() == ['one', 'one'], (what, a.ran(), a.seen)
            # The session goes on, and knows nothing of that prompt.
            assert a.answers('t3') and a.ran() == ['one', 'one', 'two'], (what, a.ran())
            assert 'Second' not in json.dumps(a.record()['history']), (what, a.record()['history'])


def k85_evidence():
    """Only the known refusal is one: a text that quotes it, or another error,
    proves nothing, and nothing runs again."""
    refusal = 'You have exhausted your quota on this model.'
    for said in ('Internal error reading log with RESOURCE_EXHAUSTED in it', 'Internal error: line 429', 'Internal error: 503 lines',
                 f'{refusal} Quota resets at 2099-01-01T00:00:00Z. Error reading the result.',
                 f'{refusal} It resets at an unknown time. Last tool completed before failure.'):
        with Accounts(('one', 'two')) as a:
            a.open()
            assert a.run('t1', f'A [fixture:refuse={said}]') == {'result': 'uncertain'}, (said, a.seen)
            assert a.ran() == ['one'], (said, a.ran())


def k85_model():
    """What is known of an account is of one model: another one has its own quota."""
    with Accounts(('one', 'two')) as a:
        registry = a.root / 'registry.toml'

        def family(model):
            registry.write_text(f'schema = "daimon.model-registry/v1"\n[families."google:kit"]\nmodel = "gemini-4-{model}"\n')
        family('neon')
        a.extra[-1] = 'model=google:kit'
        a.extra += ['--option', f'model-registry={registry}']
        a.usage('one', 0, Carbon=0.75)
        a.usage('two', 0.5, Carbon=0.75)
        a.open()
        a.run('t1', 'Work [fixture:quota_after_work]')
        assert a.ran() == ['two'] and a.run('t2', 'More')['reason'] == 'quota', (a.ran(), a.seen)
        family('carbon')
        assert a.answers('t3') and a.ran() == ['two', 'one'], (a.ran(), a.seen)
        assert a.record()['prompts'][-1]['config']['model'] == 'gemini-4-carbon', a.record()['prompts'][-1]
        family('neon')
        assert a.run('t4', 'More')['reason'] == 'quota' and len(a.ran()) == 2, (a.ran(), a.seen)


def k85_paid():
    """An account that may be charged is out; with no other nothing opens."""
    for paid in ({}, {'useG1Credits': True}, {'useG1Credits': False, 'modelProvider': 'gemini'}):
        with Accounts(('one', 'two')) as a:
            a.settings('one', **paid)
            a.open()
            assert a.answers('t1') and a.ran() == ['two'], (paid, a.ran())
            a.settings('two', **paid)
            assert a.run('t2', 'More') == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, a.seen
            assert a.open()['event'] == 'open_failed' and a.ran() == ['two'], (paid, a.seen)
    with Accounts(('one', 'two')) as a:
        shared = a.home('one') / '.gemini' / 'config' / 'config.json'
        shared.parent.mkdir()
        shared.write_text('{"userSettings": {"useAiCredits": true}}')
        a.open()
        assert a.answers('t1') and a.ran() == ['two'], a.ran()

    # Its settings change while it is being taken: they are read again after
    # each wait, before the agent starts and before it gets the prompt.
    def credits(a, name):
        a.settings(name, useG1Credits=True)

    def key(a, name):
        a.settings(name, useG1Credits=False, modelProvider='gemini')

    def shared(a, name):
        (a.home(name) / '.gemini' / 'config').mkdir()
        (a.home(name) / '.gemini' / 'config' / 'config.json').write_text('{"userSettings": {"useAiCredits": true}}')

    def gone(a, name):
        (a.home(name) / '.gemini' / 'antigravity-cli' / 'settings.json').unlink()
    out = {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}
    for what, change in [('usage', c) for c in (credits, key, shared, gone)] + [('load', credits)]:
        with Accounts(('one', 'two')) as a:
            a.open()
            a.run('t1', 'First')
            a.limit('one')
            with a.held('two', what) as there:
                a.submit('t2', 'Second')
                there()
                change(a, 'two')
            assert a.outcome('t2') == out and a.ran() == ['one', 'one'], (what, change.__name__, a.ran(), a.seen)
            assert len(a.record()['opened']) == (1 if what == 'usage' else 2), (what, change.__name__, a.record()['opened'])
    with Accounts(('one', 'two')) as a:
        a.open()
        a.w.send(turn('t1', 'First')[0])
        assert a.w.wait('prepared', 10), 'not prepared'
        credits(a, 'one')
        a.w.send(turn('t1', 'First')[1])
        assert a.outcome('t1') == out and 'prompts' not in a.record(), a.seen
        assert a.answers('t2') and a.ran() == ['two'], (a.ran(), a.seen)


def k30():
    with Agy() as a:
        originals = a.root / 'originals'
        originals.mkdir()
        a.extra = ['--option', f'attachments={originals}']
        a.open()
        picture = b'\x89PNG not really'
        digest = hashlib.sha256(picture).hexdigest()
        (originals / digest).write_bytes(picture)

        def attached(d):
            return [{'name': 'p.png', 'media_type': 'image/png', 'bytes': len(picture), 'digest': 'sha256:' + d}]
        assert a.run('t1', 'Look', attached(digest))['result'] == 'completed'
        a.run('t2', 'And without')
        assert a.run('t3', 'Lost', attached('0' * 64)) == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, a.seen
        r = a.record()
        assert [p['images'] for p in r['prompts']] == [[['image/png', digest]], []], r['prompts']


class Muse(Agy):
    """One adapter of the Muse route; its sessions, oldest first."""

    def __init__(self, extra=()):
        super().__init__(extra, 'acp-muse')
        self.extra = [*extra, '--env', f'HOME={self.root}']
        self.state.mkdir()

    def put(self, name, value):
        (self.state / name).write_text(json.dumps(value))

    def records(self):
        found = [json.loads(p.read_text()) for p in self.state.glob('native-*.json')]
        return sorted(found, key=lambda r: r['history'][0]['t'] if r['history'] else time.time())


UNAVAILABLE = {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}


def k40():
    with Muse() as a:
        native = a.open()['native_session']
        a.run('t1', 'Hello')
        a.w.send({'op': 'relocate', 'workspace': str(a.root)})
        assert a.w.wait('relocated', 10), 'not relocated'
        own_processes.end(a.state, pair='muse')
        time.sleep(0.5)
        assert a.run('t2', 'After its process died')['result'] == 'completed', a.seen
        a.open(native)
        a.run('t3', 'After a restart')
        r = a.record()
        start, resume = 'session/start', 'session/resume'
        assert [[m, ws, own(who)] for m, ws, who in r['opened']] == [[start, str(a.ws), 'k@body'], [resume, str(a.root), 'k@body'],
                               [resume, str(a.root), 'k@body'], [resume, str(a.ws), 'k@body']], r['opened']
        assert not [h for h in r['history'] if 'k@body' in h['text']], r['history']
        assert '--contributor-mode on' in ' '.join(r['argv']), r['argv']

        # An API key is another way to pay: no prompt reaches Muse.
        for account in ({'state': 'apiKey', 'credentialRequired': True}, {'state': 'accountLogin', 'credentialRequired': False}):
            a.put('muse-account.json', account)
            assert a.run('t4', 'Not this way') == UNAVAILABLE, a.seen
        (a.state / 'muse-account.json').unlink()
        assert len(a.record()['history']) == 3, a.record()['history']
        assert a.run('t5', 'Now')['result'] == 'completed', a.seen

        a.put('muse-forgets', True)
        a.open(native)
        assert a.run('t6', 'Who are you') == {'result': 'uncertain'}, a.seen


def k106(route):
    with Agy((), route) as a:
        def told():
            return json.loads(next(a.state.glob('native-*.json')).read_text()).get('prompt_context', [])
        native = a.open()['native_session']
        a.run('t1', 'Wait [fixture:wakeup=look at the build]')
        a.run('t2', 'And now')
        assert not told(), told()
        a.open(native)
        a.run('t3', 'After a restart')
        a.run('t4', 'And then')
        [once] = told()
        assert 'look at the build' in once and '43 15 * * *' in once and 'comes back' not in once, once
        a.open(native)
        a.run('t5', 'After another')
        assert len(told()) == 1, told()


def k105(route):
    with (Muse() if route == 'acp-muse' else Agy((), route)) as a:
        native = a.open()['native_session']
        a.run('t1', 'Hello')
        out = a.state / ('muse-account.json' if route == 'acp-muse' else 'signed-out')
        out.write_text(json.dumps({'state': 'loggedOut', 'credentialRequired': True}))
        said = a.open(native)
        assert said['event'] == 'open_failed' and said['account'] is True, said
        out.unlink()
        assert a.open(native)['event'] == 'opened', a.seen
        # Anything else that does not open is not of the account.
        a.w.close()
        a.w = None
        next(a.state.glob('adapter-*.json')).write_text('{')
        said = a.open(native)
        assert said['event'] == 'open_failed' and said['account'] is False, said


def k41():
    with Muse() as a:
        servers = [*listed(a.root), {'name': 'elsewhere', 'command': sys.executable, 'harnesses': ['claude']}]
        servers[0]['harnesses'] = ['muse']
        none, a.extra = a.extra, [*a.extra, '--mcp-servers', owner_list(a.root, servers)]
        native = a.open()['native_session']
        a.run('t1', 'Hello')
        used = json.loads((a.state / 'mcp-used.json').read_text())
        assert set(used) == {'daimon', 'good', 'plain', 'leaky', 'remote'}, sorted(used)
        good = used['good']
        assert good['digest']['result']['content'][0]['text'] == hashlib.sha256(TOKEN.encode()).hexdigest(), good
        assert good['tools'] == ['digest'] and 'error' in good['other'], f'a tool outside the list: {good}'
        assert used['remote'] == {'url': 'http://127.0.0.1:9/mcp'}, used['remote']
        assert TOKEN not in json.dumps(a.record()), 'the secret is in the command line'
        assert states(a.state)['good'] == 'configured' and states(a.state)['elsewhere'] == 'not_selected', states(a.state)

        mine = {'mine': {'command': 'true'}}
        for own in (a.ws / '.mcp.json', a.root / '.config' / 'muse' / 'settings.json'):
            own.parent.mkdir(parents=True, exist_ok=True)
            own.write_text(json.dumps({'mcpServers': mine}))
            refused = a.open(native)
            assert str(own) in refused.get('reason', ''), refused
            assert a.open(native, none)['event'] == 'opened', 'without a list Muse runs as it is configured'
            own.unlink()
        a.open(native)
        a.put('muse-plugins.json', mine)
        assert a.run('t2', 'With a plugin') == UNAVAILABLE, a.seen
        refused = a.open(native)
        assert 'outside the owner\'s list: "mine"' in refused.get('reason', ''), refused
        assert len(a.record()['history']) == 1, a.record()['history']


def k42():
    later = (int(time.time()) + 7200) * 1000
    with Muse() as a:
        a.open()
        quota = {'result': 'refused_before_work', 'reason': 'quota'}
        assert a.run('t1', f'A [fixture:quota_once,quota_reset={later}]') == {**quota, 'reset': later}, a.seen
        assert a.run('t2', 'B [fixture:quota_once]') == {**quota, 'reset': None}, a.seen
        for tid, how in (('t3', 'quota_after_work'), ('t4', 'quota_after_work=log')):
            got = a.run(tid, f'{tid} [fixture:{how},quota_reset={later}]')
            assert got['result'] == 'interrupted' and got['cause']['cause'] == 'quota_after_work', got
        assert a.run('t5', 'C [fixture:refuse=API error 429: slow down]') == {'result': 'uncertain'}, a.seen
        assert a.run('t6', 'D [fixture:busy_once]') == {'result': 'refused_before_work', 'reason': 'busy', 'reset': None}, a.seen


def k43():
    with Muse() as a:
        plain, lean = a.extra, [*a.extra, '--option', 'lean-resume-tokens=5000']
        (a.ws / 'CONTINUITY.md').write_text('We build a bridge.')
        native = a.open(None, lean)['native_session']
        a.run('t1', 'First [fixture:tokens=4999]')
        a.run('t2', 'Second [fixture:tokens=5000]')
        a.run('t3', '/status [fixture:tokens=5000]')
        assert len(a.records()) == 1, 'renewed below the threshold, or for a command'
        a.open(native, plain)
        a.run('t4', 'Fourth [fixture:tokens=5000]')
        assert len(a.records()) == 1, 'renewed without the option'

        def renewed(tid, text):
            a.submit(tid, text)
            call = a.w.wait('controller_call', 10, a.seen)
            assert call and call['turn'] is None and call['op']['op'] == 'goal_get', a.seen
            goal = {'objective': 'Reach the other side', 'revision': 1, 'status': 'active'}
            a.w.send({'op': 'controller', 'call': call['call'], 'reply': {'reply': 'ok', 'goal': goal, 'consultation': None}})
            return a.outcome(tid)
        assert a.open(native, lean)['native_session'] == native
        assert renewed('t5', 'Fifth')['result'] == 'completed', a.seen
        old, new = a.records()
        assert old['id'] == native and len(old['history']) == 4, old['history']
        assert (a.state / 'muse-sessions' / native / 'view.json').exists(), 'the history is gone'
        seed, _, said = new['history'][0]['text'].partition('[end Gateway continuity block]\n\n')
        assert said.startswith('human:1: Fifth') and seed.startswith('[Gateway continuity block sha256:'), new['history']
        for part in ('(CONTINUITY.md):\nWe build a bridge.', 'goal (active):\nReach the other side', 'Human: human:1: First',
                     'Daimon: Reply: human:1: Fourth'):
            assert part in seed, (part, seed)
        assert own(new['identity']) == 'k@body', new

        # The core knows one id; the new session goes on after a restart.
        got = a.open(native, lean, recovering=['t5'])
        assert got['native_session'] == native and got['recovered'][0]['outcome']['result'] == 'completed', got
        a.run('t6', 'Sixth [fixture:tokens=5000]')
        assert [len(r['history']) for r in a.records()] == [4, 2], a.records()

        # A new session whose first prompt never came is not gone on with.
        a.put('muse-account.json', {'state': 'apiKey', 'once_open': True})
        assert renewed('t7', 'Seventh') == UNAVAILABLE, a.seen
        (a.state / 'muse-account.json').unlink()
        a.open(native, plain)
        a.run('t8', 'Eighth [fixture:tokens=5000]')
        assert sorted(len(r['history']) for r in a.records()) == [0, 3, 4], a.records()
        (a.state / 'muse-finds-empty').touch()
        a.open(native, lean)
        a.put('muse-account.json', {'state': 'apiKey', 'once_open': True})
        assert renewed('t9', 'Ninth') == UNAVAILABLE, a.seen
        (a.state / 'muse-account.json').unlink()
        a.open(native, plain)
        a.run('t10', 'Tenth')
        assert sorted(len(r['history']) for r in a.records()) == [0, 0, 4, 4], a.records()
        refused = a.open(native, [*plain, '--option', 'lean-resume-tokens=1000'])
        assert 'between 1024 and 4000000' in refused.get('reason', ''), refused


def k44():
    with Muse() as a:
        originals = a.root / 'originals'
        originals.mkdir()
        a.extra += ['--option', f'attachments={originals}']
        a.open()
        picture = b'\x89PNG not really'
        digest = hashlib.sha256(picture).hexdigest()
        (originals / digest).write_bytes(picture)

        def attached(d):
            return [{'name': 'p.png', 'media_type': 'image/png', 'bytes': len(picture), 'digest': 'sha256:' + d}]
        assert a.run('t1', 'Look', attached(digest))['result'] == 'completed'
        a.run('t2', 'And without')
        assert a.run('t3', 'Lost', attached('0' * 64)) == UNAVAILABLE, a.seen
        r, kept = a.record(), f'telegram_images/{digest}.png'
        assert r['images'] == [[['image/png', digest]], []], r['images']
        assert (a.ws / kept).read_bytes() == picture
        assert [kept in h['text'] for h in r['history']] == [True, False], r['history']


def k45():
    with Muse() as a:
        a.open()
        first = a.run('t1', 'Remind me [fixture:background=300,wake_slow=1200,wake_text=Time is up]')
        time.sleep(0.6)
        second = a.run('t2', 'Another thing')
        assert a.late() == [('t1', 'Time is up')], a.late()
        for text, got in (('Remind me', first), ('Another thing', second)):
            assert len(answer(got)) == 1 and f'Reply: human:1: {text}' in answer(got)[0], got

        a.run('t3', 'Again [fixture:background=200,wake_slow=20000]')
        time.sleep(0.5)
        a.submit('t4', 'Never mind')
        time.sleep(0.3)
        a.w.send({'op': 'interrupt', 'turn': 't4'})
        assert a.outcome('t4', 5) == {'result': 'interrupted', 'cause': {'cause': 'requested'}}, a.seen
        assert 'Go on' in answer(a.run('t5', 'Go on'))[0]
        assert not [h for h in a.record()['history'] if 'Never mind' in h['text']], a.record()['history']
        assert a.late() == [('t1', 'Time is up')], a.late()


def k46():
    with Muse() as a:
        native = a.open()['native_session']
        a.run('t1', 'Write [fixture:approval]')
        said = json.loads((a.state / 'approval.json').read_text())
        assert (said['approvalId'], said['choiceId'], said['requirementId']) == ('ap-1', 'c-no', {'stage': 1}), said
        a.w.close()
        holder = subprocess.Popen(['flock', str(a.state / 'muse-sessions' / native / 'lock'), 'sleep', '1.5'])
        try:
            time.sleep(0.3)
            assert a.open(native)['event'] == 'opened', a.seen
        finally:
            holder.wait()
        assert a.run('t2', 'Hello')['result'] == 'completed', a.seen


def k47():
    with Muse() as a:
        native = a.open()['native_session']
        (a.state / 'muse-finds-empty').touch()
        assert a.open(native)['event'] == 'opened', a.seen
        (a.state / 'muse-finds-empty').unlink()
        assert a.open(native)['event'] == 'opened', a.seen
        (a.root / 'moved').mkdir()
        a.w.send({'op': 'relocate', 'workspace': str(a.root / 'moved')})
        assert a.w.wait('relocated', 10), 'not relocated'
        assert a.run('t1', 'Hello')['result'] == 'completed', a.seen
        assert a.open(native, recovering=['t1'])['native_session'] == native, a.seen
        assert 'I remember 1 earlier' in answer(a.run('t2', 'Again'))[0], a.seen
        for held in a.state.glob('muse-sessions/*/view.json'):
            held.unlink()
        lost = a.open(native)
        assert 'sessionNotFound' in lost.get('reason', ''), ('a lost session was taken for an empty one', lost)


def k48():
    """A prompt is taken back while Muse runs a turn of its own: the stop is
    done when that turn is over, or the process is."""
    def waiting(a, how):
        a.open()
        a.run('t1', f'Again [fixture:background=200,wake_slow=20000,wake_stop={how},wake_text=TOO_LATE]')
        time.sleep(0.5)
        a.submit('t2', 'Never mind')
        time.sleep(0.3)
        a.w.send({'op': 'interrupt', 'turn': 't2'})
        return time.time()
    with Muse() as a:
        asked = waiting(a, 'late')
        assert a.outcome('t2', 5) == {'result': 'interrupted', 'cause': {'cause': 'requested'}}, a.seen
        assert time.time() - asked > 1, 'told as stopped while a turn ran'
        assert 'Go on' in answer(a.run('t3', 'Go on'))[0], a.seen
    with Muse() as a:
        waiting(a, 'refused')
        assert a.w.p.wait(8) == 5, 'the turn that does not stop was left running'
        a.watch(0.3)
        assert not [e for e in a.seen if e['event'] == 'outcome' and e['turn'] == 't2'], a.seen
        assert a.late() == [], a.late()


def k49():
    """The old session is left only when nothing in it can still report."""
    with Muse(['--option', 'lean-resume-tokens=1024']) as a:
        native = a.open()['native_session']
        a.run('t1', 'First [fixture:tokens=5000,background=1200,wake_text=Ready]')
        assert a.run('t2', 'Second [fixture:tokens=5000]')['result'] == 'completed', a.seen
        assert a.w.wait('late_text', 5, a.seen) and a.late() == [('t1', 'Ready')], a.seen
        a.run('t3', 'Third [fixture:tokens=5000]')
        assert len(a.records()) == 1, 'renewed before the report was seen to be over'
        a.put('muse-schedules.json', [{'jobId': 'j'}])
        a.run('t4', 'Fourth [fixture:tokens=5000]')
        assert len(a.records()) == 1, 'renewed with something planned'
        (a.state / 'muse-schedules.json').unlink()

        # A refused prompt, or one taken back, uses nothing up.
        assert a.run('t5', 'Fifth [fixture:busy_once]')['reason'] == 'busy', a.seen
        assert len(a.records()) == 2, 'not renewed'
        assert a.run('t6', 'Sixth')['result'] == 'completed', a.seen
        a.run('t7', 'Seventh')
        refused, sixth, seventh = [h['text'] for h in a.records()[-1]['history']]
        assert 'Human: human:1: First' in refused and 'Human: human:1: First' in sixth, sixth
        assert 'continuity block' not in seventh, seventh
        assert a.open(native)['event'] == 'opened', a.seen


def k50():
    """Which session is in use is never guessed."""
    def opens(a, native):
        got = a.open(native)
        return got['event'] == 'opened' or got['reason']

    with Muse() as a:
        native = a.open()['native_session']
        assert a.run('t1', 'A [fixture:busy_once]')['reason'] == 'busy', a.seen
        assert opens(a, native) is True, 'a session whose one prompt was refused is lost'
        blocked = a.state / f'muse-session-{native}.tmp'
        blocked.mkdir()
        assert a.run('t2', 'Hello') == UNAVAILABLE, a.seen
        assert not [h for r in a.records() for h in r['history'] if 'Hello' in h['text']], a.records()
        blocked.rmdir()
        assert a.run('t3', 'Hello')['result'] == 'completed', a.seen
        for held in a.state.glob('muse-sessions/*/view.json'):
            held.unlink()
        assert 'sessionNotFound' in str(opens(a, native)), 'a used session was replaced'

    with Muse(['--option', 'lean-resume-tokens=1024']) as a:
        native = a.open()['native_session']
        a.run('t1', 'First [fixture:tokens=5000]')
        a.run('t2', 'Second')
        assert len(a.records()) == 2, 'not renewed'
        kept = a.state / f'muse-session-{native}.json'
        for broken in ('{"session": "', '{}', '[]'):
            whole = kept.read_text()
            kept.write_text(broken)
            assert kept.name in str(opens(a, native)), 'went on in an older session'
            assert kept.read_text() == broken, 'written over'
            kept.write_text(whole)
        assert opens(a, native) is True, a.seen
        assert 'I remember 1 earlier' in answer(a.run('t3', 'Third'))[0], a.seen


def k51():
    """What another asker has in the background may be told in any turn, so the
    text of that turn is kept for nobody; once it is over there is no doubt."""
    for other in ({'author': 'human:2'}, {'place': 'elsewhere'}, {'author': 'module:alert', 'place': 'internal'}):
        with Muse() as a:
            native = a.open()['native_session']
            a.run('t1', 'Mine [fixture:background=600,wake_joins,wake_text=PRIVATE_A]')
            got = a.run('t2', 'Other request [fixture:slow=1500]', **other)
            told = json.dumps([e for e in a.seen if e['event'] != 'late_text'])
            assert got['result'] == 'completed' and answer(got) == [] and 'PRIVATE_A' not in told, (got, told)
            assert (None, 'PRIVATE_A') in a.late() and {t for t, _ in a.late()} == {None}, a.late()
            assert a.answers('t3', **other), 'no answer when all is over'

    with Muse() as a:
        native = a.open()['native_session']
        a.run('t1', 'Mine [fixture:background=600,wake_joins,wake_text=My report]')
        got = answer(a.run('t2', 'More [fixture:slow=1500]'))
        assert 'My report' in got and 'More' in got[-1] and a.late() == [], (got, a.late())
        a.run('t3', 'Long [fixture:background=600000]')
        assert a.answers('t4') and not a.answers('t5', author='human:2'), 'answered while the other one has work'
        (a.state / 'muse-fires').write_text('next')
        assert not a.answers('t6') and a.answers('t7', author='human:3') is False, 'what a schedule brings has no known asker'


def k51_restart():
    """Work in the background ends with its process. What Muse still tells of
    it, or of a schedule, goes to nobody, and then there is no doubt left."""
    def die(a):
        # Muse is held first: with its adapter dead it would read the end of its
        # input and could end in order before it is killed.
        own_processes.end(a.state, pair='muse', sig=signal.SIGSTOP)
        a.w.p.kill()
        a.w.p.wait()
        own_processes.end(a.state, pair='muse', sig=signal.SIGKILL)

    def close(a):
        a.w.close()

    secret = 'PRIVATE_A'
    for end in (die, close):
        with Muse() as a:
            native = a.open()['native_session']
            a.run('t1', f'Mine [fixture:background=600000,wake_text={secret}]')
            assert not a.answers('t2', author='human:2'), 'it is at work'
            end(a)
            a.open(native)
            assert a.answers('t3', author='human:2'), 'it ended with its process'

            a.run('t4', f'Mine [fixture:background=600000,monitor,wake_text={secret}]')
            end(a)
            assert a.open(native)['event'] == 'opened', a.seen
            if end is close:
                assert a.w.wait('late_text', 5, a.seen), a.seen
                a.watch(0.3)
            got = a.run('t5', 'A question', author='human:2')
            assert secret not in json.dumps([e for e in a.seen if e['event'] != 'late_text']), a.seen
            assert (None, secret) in a.late(), a.late()
            assert bool(answer(got)) == (end is close), (got, 'told in a turn of its own only after an ordered end')
            assert a.answers('t6', author='human:2'), 'no answer when all is over'

            # A schedule fires, and its turn leaves work in the background.
            (a.state / 'muse-fires').write_text('idle')
            assert a.w.wait('late_text', 5, a.seen), a.seen
            assert (None, 'Fired') in a.late(), a.late()
            assert not a.answers('t7', author='human:2'), 'the work of a schedule has no known asker'
            end(a)
            a.open(native)
            assert a.answers('t8', author='human:2') and 'PRIVATE_SCHEDULE' not in json.dumps(a.seen), a.seen

    # A worker that dies in the middle of a prompt leaves nobody without answers.
    with Muse() as a:
        native = a.open()['native_session']
        a.submit('t1', 'Mine [fixture:slow=5000]')
        time.sleep(0.6)
        die(a)
        a.open(native)
        assert a.answers('t2', author='human:2'), 'no answer after a worker that died'


def k52():
    """Work that is left can run as soon as its session opens: on another way
    to pay nothing opens, and with the subscription it goes on."""
    with Muse() as a:
        native = a.open()['native_session']
        a.run('t1', 'Mine [fixture:background=600000,monitor]')
        (a.state / 'muse-fires').write_text('idle')
        assert a.w.wait('late_text', 5, a.seen), a.seen
        a.w.close()
        before = a.record()
        a.put('muse-account.json', {'state': 'apiKey', 'credentialRequired': True})
        (a.state / 'muse-fires').write_text('idle')
        a.seen.clear()
        for start in (native, None):
            refused = a.open(start)
            assert 'subscription' in refused.get('reason', ''), refused
        a.watch(1)
        assert a.late() == [] and a.record() == {**before, 'argv': a.record()['argv']}, (a.seen, a.record())
        (a.state / 'muse-account.json').unlink()
        assert a.open(native)['event'] == 'opened', a.seen
        assert a.w.wait('late_text', 5, a.seen), 'what was left did not go on'

        a.put('muse-account.json', {'state': 'apiKey', 'credentialRequired': True})
        a.watch(1)
        opened = a.record()['opened']
        a.w.send({'op': 'relocate', 'workspace': str(a.root)})
        a.watch(1)
        assert a.record()['opened'] == opened, 'opened in another workspace'


def k59():
    """A worker dies with the core's requests unread: the next one says that
    they never reached the harness."""
    for route in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        for unread in ('steer', 'commit'):
            root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k59-'))
            state, ws, workers = str(root / 'state'), root / 'ws', []
            ws.mkdir()
            try:
                w = Worker(route, state, 'h')
                workers.append(w)
                w.send(open_req(str(ws)))
                native = w.wait('opened', 30)['native_session']
                prepare, commit = turn('t1', 'Work [fixture:slow=6000]')
                w.send(prepare)
                assert w.wait('prepared', 10)
                if unread == 'steer':
                    w.send(commit)
                    assert w.wait('accepted', 20), f'{route}: not started'
                w.p.send_signal(signal.SIGSTOP)
                w.send(commit if unread == 'commit' else steer('t1', 'a-t2', 'And this'))
                w.p.kill()
                w.p.wait()
                w = Worker(route, state, 'h')
                workers.append(w)
                w.send({**open_req(str(ws), native), 'recovering': ['t1']})
                seen = []
                got = w.wait('opened', 40, seen)
                want = ['a-t1'] if unread == 'steer' else []
                assert got and [r['given'] for r in got['recovered']] == [want], f'{route}, {unread}: {seen}'
            finally:
                for w in workers:
                    w.close()
                own_processes.end(state)
                shutil.rmtree(root, ignore_errors=True)


def k70():
    """The power goes once a prompt or a steer is with the harness: what is
    left on the disk says that it may have been given."""
    for route in ('claude-agent-sdk', 'codex'):
        for last in ('commit', 'steer'):
            root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k70-'))
            state, ws, workers = root / 'state', root / 'ws', []
            ws.mkdir()
            try:
                shim = root / 'power_loss.so'
                subprocess.run(['cc', '-shared', '-fPIC', '-o', shim, pathlib.Path(__file__).with_name('power_loss.c'),
                                '-ldl'], check=True)
                w = Worker(route, str(state), 'h', env={'LD_PRELOAD': str(shim)})
                workers.append(w)
                w.send(open_req(str(ws)))
                native = w.wait('opened', 30)['native_session']
                prepare, commit = turn('t1', 'Work [fixture:slow=6000]')

                def written():
                    """The kernel wrote all of it by itself meanwhile."""
                    for p in state.glob('*.lost'):
                        p.unlink()
                w.send(prepare)
                assert w.wait('prepared', 10)
                if last == 'commit':
                    written()
                w.send(commit)
                assert w.wait('accepted', 20), f'{route}: not started'
                want = ['a-t1']
                journal = next(state.glob('adapter-*.json'))
                if last == 'steer':
                    written()
                    w.send(steer('t1', 'a-t2', 'And this'))
                    want.append('a-t2')
                    end = time.time() + 10
                    while 'a-t2' not in journal.read_text():
                        assert time.time() < end, f'{route}: not steered'
                        time.sleep(0.01)
                    time.sleep(0.3)
                w.p.send_signal(signal.SIGSTOP)
                w.p.kill()
                w.p.wait()
                own_processes.end(state, sig=signal.SIGKILL)
                for p in state.glob('*.lost'):
                    p.rename(p.with_suffix(''))
                w = Worker(route, str(state), 'h')
                workers.append(w)
                w.send({**open_req(str(ws), native), 'recovering': ['t1']})
                got = w.wait('opened', 40)
                given = [r['given'] for r in got['recovered']]
                assert given == [want], f'{route}, {last}: {given}'
            finally:
                for w in workers:
                    w.close()
                own_processes.end(root)
                shutil.rmtree(root, ignore_errors=True)


SEED, WHO = 'Before this we split the work in two.', 'I am Kay, who keeps the garden.'


def context_req(ws, native):
    """An open request of a session that has something to be told first."""
    config = {'routes': [], 'placeholders': [], 'standing_identity': WHO}
    return {**open_req(ws, native), 'seed': SEED, 'config': config}


def gap(route, state, ws, native, tid, text, dies='die-at-save=3'):
    """A worker that dies once its journal says that it may have given the
    prompt: before it gives it, or (`die-before-save=4`) once it gave it and
    before the journal has the harness's answer."""
    w = Worker(route, str(state), 'h', ['--option', dies])
    w.send(context_req(str(ws), native))
    native = w.wait('opened', 30)['native_session']
    for request in turn(tid, text):
        w.send(request)
    assert w.p.wait(30) == 9, f'{route}: {w.p.returncode}'
    own_processes.end(state)
    kept = [t for p in state.glob('adapter-*.json') for t in json.loads(p.read_text())['turns'] if t['turn'] == tid]
    assert [t['given'] for t in kept] == [True], f'{route}: {kept}'
    return native


def k77():
    """What may have been given says nothing of the native session: the turn is
    told once and never given again, and later ones are served. A session that
    had turns and lost them is not replaced. What a new session is told first
    is in each prompt until the harness took one, and in none after that."""
    for route in ROUTES:
        claude = route.startswith('claude')
        for case in ('fresh', 'given', 'used', *(('recorded', 'lost') if claude else ())):
            root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k77-'))
            state, ws, workers, native = root / 'state', root / 'ws', [], None
            ws.mkdir()

            def worker(recovering=()):
                w = Worker(route, str(state), 'h', ['--option', 'start-timeout-ms=8000'])
                workers.append(w)
                w.send({**context_req(str(ws), native), 'recovering': list(recovering)})
                seen = []
                got = w.wait('opened', 20, seen)
                return w, got, seen

            def seen(words='In the gap'):
                """What the harness keeps that has these words."""
                return [(p.name, line) for p, text in file_texts(sorted(state.rglob('*')))
                        if not p.name.startswith('adapter-')
                        for line in text.splitlines() if words in line]

            def told_first(text):
                """The prompt with this text says what was before it, and who
                the harness is where nothing else does."""
                lines = [line for _, line in seen(text)]
                assert lines, f'{route}, {case}: {text} is nowhere'
                in_prompt = route == 'acp-goose'
                return (any(SEED in line for line in lines), any(WHO in line for line in lines) or not in_prompt)
            try:
                if case in ('used', 'lost'):
                    w, got, _ = worker()
                    native = got['native_session']
                    runs(w, 't0')
                    w.close()
                dies = 'die-before-save=4' if case == 'given' else 'die-at-save=3'
                native = gap(route, state, ws, native, 't1', 'In the gap', dies)
                once = seen()
                assert bool(once) == (case == 'given'), f'{route}, {case}: {once}'
                records = list(state.glob(f'projects/*/{native}.jsonl'))
                if case == 'recorded':  # it was given, and nothing came back of it
                    entry = {'type': 'user', 'uuid': 'u1', 'message': {'role': 'user', 'content': 'Got it'}}
                    place = state / 'projects' / re.sub(r'[^A-Za-z0-9]', '-', str(ws))
                    place.mkdir(parents=True, exist_ok=True)
                    (place / f'{native}.jsonl').write_text(json.dumps(entry) + '\n')
                for p in records if case == 'lost' else ():
                    p.unlink()
                w, got, told = worker(['t1'])
                if case == 'lost':
                    assert records and not got and told[-1]['event'] == 'open_failed', f'{route}: replaced: {told}'
                    continue
                assert got and got['native_session'] == native, f'{route}, {case}: {told}'
                assert [(r['given'], r['outcome']) for r in got['recovered']] == [(['a-t1'], None)], f'{route}, {case}: {got}'
                taken = case == 'used' or case == 'given' and dict(got['recovered'][0]['attempts']).get('a-t1') == 'incorporated'
                runs(w, 't2', 'Second')
                first = told_first('In the gap' if taken and case == 'given' else 'Hello' if case == 'used' else 'Second')
                assert first == (True, True), f'{route}, {case}: not told what was before: {first}'
                w.close()
                w, got, told = worker()
                assert got and not got['recovered'], f'{route}, {case}: told again: {told}'
                before = len(seen(SEED))
                runs(w, 't3', 'Third')
                assert len(seen(SEED)) == before, f'{route}, {case}: still told what was before'
                assert len(seen()) == len(once), f'{route}, {case}: given again: {seen()}'
            finally:
                for w in workers:
                    w.close()
                own_processes.end(root)
                shutil.rmtree(root, ignore_errors=True)


def k79():
    """A journal that is damaged is not a new one: the session is refused, with
    the reason, and the file stays as it is."""
    for route in ('claude-sdk', 'codex', 'acp-antigravity', 'acp-muse'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k79-'))
        state, ws, workers = root / 'state', root / 'ws', []
        ws.mkdir()

        def opens(native=None):
            w = Worker(route, str(state), 'h')
            workers.append(w)
            w.send(open_req(str(ws), native))
            seen = []
            return w, w.wait('opened', 20 if native is None else 5, seen), seen
        try:
            w, got, _ = opens()
            native = got['native_session']
            runs(w, 't1')
            w.close()
            journal = next(state.glob('adapter-*.json'))
            whole = journal.read_bytes()
            for damaged in (whole[:len(whole) // 2], b''):
                journal.write_bytes(damaged)
                w, got, told = opens(native)
                assert not got and told[-1]['event'] == 'open_failed' and told[-1]['reason'].startswith('journal: '), f'{route}: {told}'
                w.close()
                assert journal.read_bytes() == damaged, f'{route}: the evidence was replaced'
            journal.write_bytes(whole)
            w, got, told = opens(native)
            assert got and got['native_session'] == native, f'{route}: {told}'
            runs(w, 't2')
        finally:
            for w in workers:
                w.close()
            own_processes.end(root)
            shutil.rmtree(root, ignore_errors=True)


def k78():
    """What a dead worker's harness left, wide and deep, has all ended before
    the next one opens, also one that can hardly open a file."""
    for route, wide, deep in [(r, *tree) for r in ('codex', 'claude-sdk') for tree in ((18, 1), (1, 12))]:
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k78-'))
        state, ws, workers = root / 'state', root / 'ws', []
        ws.mkdir()
        sleeper, native = root / 'sleeper', root / 'native'
        os.mkfifo(root / 'never')  # a shell that waits is one process everywhere; `sleep` may not run by another name
        sleeper.write_text(f'read never < {root}/never\n')
        native.write_text(f"""#!/bin/sh
if [ "$1" = level ]; then
  for i in $(seq {wide}); do sh {sleeper} & done
  [ "$2" -gt 1 ] && "$0" level $(($2 - 1)) &
  exec sh {sleeper}
fi
[ "$1" = {route} ] && "$0" level {deep} </dev/null >/dev/null 2>&1 &
{FIXTURE} "$@"
[ "$1" = {route} ] && wait
""")
        native.chmod(0o755)

        def sleepers():
            return sum(line == f'sh\0{sleeper}\0' for _, line in file_texts(pathlib.Path('/proc').glob('[0-9]*/cmdline')))
        try:
            a = Worker(route, str(state), 'h', ['--native', str(native)])
            workers.append(a)
            a.send(open_req(str(ws)))
            session = a.wait('opened', 30)['native_session']
            runs(a, 't1')
            end = time.time() + 60
            while (there := sleepers()) < (wide + 1) * deep:
                assert time.time() < end, f'{route}, {wide} wide, {deep} deep: only {there} processes of the tree started'
                time.sleep(0.05)
            a.p.kill()
            a.p.wait()
            b = Worker(route, str(state), 'h', before=lambda: resource.setrlimit(resource.RLIMIT_NOFILE, (16, 4096)))
            workers.append(b)
            b.send(open_req(str(ws), session))
            seen = []
            got = b.wait('opened', 30, seen)
            assert got and not sleepers(), f'{route}, {wide} wide, {deep} deep: {sleepers()} left, {seen}'
            runs(b, 't2')
        finally:
            for w in workers:
                w.close()
            own_processes.end(root)
            shutil.rmtree(root, ignore_errors=True)


def k54():
    words = 'I am Kit.\nI keep "quotes" and $(signs) as they are.'
    for route in ('codex', 'claude-sdk', 'acp-goose'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k54-'))
        state, ws = str(root / 'state'), root / 'ws'
        ws.mkdir()
        w = Worker(route, state, 'h')
        try:
            w.send({**open_req(str(ws)), 'config': {'routes': [], 'placeholders': [], 'standing_identity': words}})
            got = w.wait('opened', 30)
            assert got and got['identity']['identity'] == 'k@body', f'{route}: {got}'
            runs(w, 't1')
            record = json.loads(next(pathlib.Path(state).glob('native-*.json')).read_text())
            given = record['history'][0]['text'] if route == 'acp-goose' else record['identity']
            assert words in given, f'{route}: {given}'
        finally:
            w.close()
            own_processes.end(state)
            shutil.rmtree(root, ignore_errors=True)


def k54_resumed():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k54-'))
    state, native = str(root / 'state'), None
    (root / 'ws').mkdir()
    try:
        for n, words in enumerate(('One', 'Two', 'Two', 'Three')):
            w = Worker('codex', state, 'h')
            try:
                w.send({**open_req(str(root / 'ws'), native),
                        'config': {'routes': [], 'placeholders': [], 'standing_identity': words}})
                native = w.wait('opened', 30)['native_session']
                runs(w, f't{n}a')
                runs(w, f't{n}b')
            finally:
                w.close()
        told = json.loads(next(pathlib.Path(state).glob('native-*.json')).read_text())['told']
        assert [own(t).split('\n\n')[-1] for t in told] == ['One', 'Two', 'Three'], told
    finally:
        own_processes.end(state)
        shutil.rmtree(root, ignore_errors=True)


def k54_entry():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k54-'))
    cmd, file = entry_config(root, []), root / 'identity.md'
    config = json.loads((root / 'entry.json').read_text())
    (root / 'entry.json').write_text(json.dumps({**config, 'standing_identity': str(file)}))
    file.write_text('I am Kit.')
    file.chmod(0o600)
    subprocess.run(gated([pathlib.Path(TARGET) / 'daimon-engine-flag', root / 'flag.sqlite', 'assign', '100:8', 'new']),
                   check=True, stdout=subprocess.DEVNULL)

    def served(check):
        """Starts the entry; `check` gets its health and its core's view."""
        (root / 'ready.json').unlink(missing_ok=True)
        p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            end, seen = time.time() + 40, None
            while time.time() < end:
                time.sleep(0.2)
                if (root / 'ready.json').exists() and (root / 'ready.json').read_text().endswith('\n'):
                    url = 'http://' + json.loads((root / 'ready.json').read_text())['status'] + '/v1/'
                    seen = [json.load(urllib.request.urlopen(url + v, timeout=5)) for v in ('health', 'observe')]
                    if check(*seen):
                        return
            raise AssertionError(f'not reached: {seen}')
        finally:
            p.kill()
            p.wait()

    def told(view):
        return [d['text'] for d in view['deliveries'] if 'standing identity' in d['text']]

    def open_now(view):
        return view['conversations'][0]['session_state'] == 'open'

    def given():
        return json.loads(next((root / 'entry' / 'adapter').glob('native-*.json')).read_text())['identity']

    try:
        served(lambda health, view: health['standing_identity'] == 'valid' and open_now(view) and not told(view))
        file.write_text('x' * (16 * 1024 + 1))
        for _ in range(2):  # also after a restart
            served(lambda health, view: 'over the limit' in health['standing_identity'] and open_now(view)
                   and not told(view))
            assert own(given()) == 'I am Kit.', 'not the last valid revision'
        file.write_text('I am Kit again.')
        served(lambda health, view: health['standing_identity'] == 'valid' and not told(view)
               and own(given()) == 'I am Kit again.')
    finally:
        own_processes.end(root)
        shutil.rmtree(root, ignore_errors=True)


def package(job):
    """What the person gets of a job: name, type and content."""
    return [(f'muse-3d-{job}.glb', 'model/gltf-binary', f'model.glb of {job}'),
            (f'muse-3d-{job}-preview.png', 'image/png', f'preview.png of {job}'),
            (f'muse-3d-{job}-concept.png', 'image/png', f'concept.png of {job}'),
            (f'muse-3d-{job}-texture-skin.bin', 'application/octet-stream', f'skin.bin of {job}')]


def k60():
    with Muse() as a:
        a.outputs = a.root / 'outputs' / 's~1'
        native = a.open()['native_session']

        def made(result):
            files = result.get('files', [])
            for f in files:
                body = pathlib.Path(f['path'])
                assert body.parent == a.outputs and stat.S_IMODE(body.stat().st_mode) == 0o600, f
                assert f['digest'] == 'sha256:' + hashlib.sha256(body.read_bytes()).hexdigest(), f
                assert f['bytes'] == body.stat().st_size, f
            return [(f['name'], f['media_type'], pathlib.Path(f['path']).read_text()) for f in files]

        got = a.run('t1', 'A chair [fixture:model=j1]')
        shutil.rmtree(a.ws / 'generated_models')
        assert answer(got) and made(got) == package('j1'), got
        assert stat.S_IMODE(a.outputs.stat().st_mode) == 0o700
        assert made(a.run('t2', 'Nothing more')) == [], 'sent again by the next turn'
        got = a.open(native, recovering=['t1'])['recovered'][0]['outcome']
        assert [f['name'] for f in got['files']] == [n for n, _, _ in package('j1')], got
        assert made(a.run('t3', 'And now?')) == [], 'sent again after a restart'
        assert made(a.run('t4', 'A table [fixture:model=j2]')) == package('j2')
        assert a.late() == [], a.late()


def k61():
    def told(job, turn, a):
        files = ['model.glb', 'preview.png', 'concept.png', 'skin.bin']
        return [(turn, f'[{name} is ready in the workspace: {a.ws}/generated_models/{job}/{file}]')
                for (name, _, _), file in zip(package(job), files)]

    with Muse() as a:
        a.open()
        a.run('t1', 'A chair [fixture:background=200,wake_model=own,wake_text=Done]')
        a.watch(1)
        assert sorted(a.late()) == sorted([*told('own', 't1', a), ('t1', 'Done')]), a.late()
        a.seen.clear()
        a.submit('t2', 'A table [fixture:hold,model=stopped]')
        time.sleep(0.6)
        a.w.send({'op': 'interrupt', 'turn': 't2'})
        assert a.outcome('t2')['result'] == 'interrupted', a.seen
        a.watch(0.5)
        assert a.late() == told('stopped', 't2', a), a.late()
        a.seen.clear()
        a.run('t3', 'Mine [fixture:background=600000]')
        got = a.run('t4', 'Other request [fixture:model=whose]', author='human:2')
        assert len(got['files']) == 4 and not [t for t in a.late() if 'is ready' in t[1]], (got, a.late())

    with Muse() as a:
        a.outputs = a.root / 'outputs' / 's~1'
        a.open()
        a.submit('t1', 'A chair [fixture:slow=1500,model=j1]')
        model = a.ws / 'generated_models' / 'j1' / 'model.glb'
        end = time.time() + 10
        while not (a.ws / '.muse-3d-jobs.jsonl').exists() and time.time() < end:
            time.sleep(0.02)
        model.write_text('something else')
        got = a.outcome('t1')['files']
        was = 'sha256:' + hashlib.sha256(b'model.glb of j1').hexdigest()
        assert (got[0]['path'], got[0]['digest']) == (str(model), was) and len(got) == 4, got


def k81(route):
    with (Muse() if route == 'acp-muse' else Agy((), route)) as a:
        a.outputs = a.root / 'outputs' / 's~1'

        def sent(result):
            """Name and content of each; a missing one has no digest."""
            shown = json.dumps([answer(result), a.seen]).replace('<daimon-file>PATH</daimon-file>', '')  # in an echoed prompt
            assert '</daimon-file>' not in shown, shown
            drafts = [e['text'] for e in a.seen if e.get('event') == 'progress']
            assert not [t for t in drafts if '\n<daimon-f' in t], drafts
            files = result.get('files', [])
            for f in files:
                assert not f.get('audience'), f'the kit guessed who it is for: {f}'
                body = pathlib.Path(f['path'])
                if f['digest']:
                    assert body.parent == a.outputs and stat.S_IMODE(body.stat().st_mode) == 0o600, f
                    assert f['digest'] == 'sha256:' + hashlib.sha256(body.read_bytes()).hexdigest(), f
                else:
                    assert body == a.ws / f['name'], f
            return [(f['name'], f['media_type'], bool(f['digest'])) for f in files]

        a.open()
        glb, txt = ('a.glb', 'model/gltf-binary', True), ('b.txt', 'text/plain', True)
        got = a.run('t1', 'One [fixture:sends=a.glb,early]')
        assert sent(got) == [glb] and 'One' in answer(got)[0], got
        assert sent(a.run('t2', 'Two [fixture:sends=b.txt+a.glb]')) == [txt, glb]
        (a.ws / 'private.txt').write_text('what work of t1 wrote later')
        assert sent(a.run('t3', 'None')) == [], 'a file nobody named'
        twice = f'Twice [fixture:sends=b.txt+b.txt+{a.ws}/b.txt]'
        assert sent(a.run('t4', twice)) == [txt]
        assert sent(a.run('t5', 'Missing [fixture:sends=c.txt?]')) == [('c.txt', 'text/plain', False)]
        got = a.run('t6', 'Only it [fixture:sends=b.txt,reply_empty]')
        assert sent(got) == [txt] and answer(got) == [], got
        for tid, tail in (('e1', '<'), ('e2', '<daimon-file>a.glb')):  # not whole, so it is text
            got = a.run(tid, f'End [fixture:sends=b.txt,tail={tail}]')
            said = [e['text'] for e in a.seen if e.get('event') == 'message' and e['turn'] == tid]
            assert sent(got) == [txt] and all(t.endswith(f'\n{tail}') for t in [answer(got)[-1], *said[-1:]]), (got, said)
        got = a.run('t7', 'How [fixture:sends=b.txt,quoted]')
        assert not got.get('files') and '```\n<daimon-file>b.txt</daimon-file>\n```' in answer(got)[-1], got
        assert a.late() == [], a.late()
        a.seen.clear()  # it shows the line, as it should
        # What is not in the answer names nothing for it.
        for tid, more, files in (('a1', '', []), ('a2', ',sends=b.txt', [txt]), ('a3', ',sends=b.txt,reply_empty', [txt])):
            got = a.run(tid, f'Aside [fixture:aside=private.txt{more}]')
            assert sent(got) == files and 'could send' not in json.dumps(answer(got)), got
        got = a.run('a4', 'Aside [fixture:aside=private.txt,reply_empty]')
        if route in ('codex', 'acp-muse'):  # with no other message, the commentary is the answer
            assert len(sent(got)) == 1 and answer(got) == ['I could send this:'], got
        else:
            assert sent(got) == [] and answer(got) == [], got
        assert a.late() == [], a.late()

        hows = ['slow=1600,deaf', *(f'hold,early{end}{more}' for end in ('', '=bare', '=line')
                                    for more in ('', ',message')[:1 if route.startswith('acp') and route != 'acp-muse' else 2])]
        for tid, (stop, how) in enumerate([(True, how) for how in hows] + [(False, how) for how in hows[1:]]):
            tid, one, two = f's{tid}', f's{tid}.txt', f's{tid}b.txt'
            a.seen.clear()
            a.submit(tid, f'Stop [fixture:{how},sends={one}+{two}]')
            end = time.time() + 10
            while not (a.ws / two).exists() and time.time() < end:
                time.sleep(0.02)
            time.sleep(0.4)
            if stop:
                a.w.send({'op': 'interrupt', 'turn': tid})
            else:  # the harness dies
                assert own_processes.end(a.state, name=r'(python|node)\S*', sig=signal.SIGKILL)
            got = a.outcome(tid)
            assert sent(got) == [] and (stop or got['result'] != 'completed'), (how, got)
            cut = how.startswith('hold') and '=' not in how
            said = [e['text'] for e in a.seen if e.get('event') == 'message'] if 'message' in how else []
            for text in [*said, *([''.join(answer(got))] if stop else [])]:  # an uncertain turn has no text
                assert text.endswith('\n<daimon-fi') == cut, (how, text)
            a.watch(0.4)
            assert a.late() == [(tid, f'[{n} is ready in the workspace: {a.ws}/{n}]') for n in (one, two)], (stop, how, a.late())
        assert sent(a.run('t8', 'And now?')) == []


def k82(route):
    with Agy((), route) as a:
        # The harness has another name for a workspace below a link.
        (a.root / 'via').symlink_to(a.root)
        real, a.ws = a.ws, a.root / 'via' / 'ws'
        a.open()
        a.w.send(goal(1, f'Write it [fixture:sends={real}/x.txt]'))
        assert a.w.wait('goal_synced', 10), 'goal not synced'
        a.run('t1', 'Go on')
        asked = a.w.wait('continuation_request', 10)
        (a.ws / 'before.txt').write_text('nobody named it')
        a.w.send({'op': 'continuation', 'request': asked['request'], 'decision': {'decision': 'continue', 'turn': 'c1'}})
        got = a.outcome('c1')
        assert [(f['name'], f['path']) for f in got['files']] == [('x.txt', f'{a.ws}/x.txt')], got


def history(a):
    return [h['text'] for h in a.record()['history']]


LONG = 'Please review the release plan for every topic.\n' + 'Details of the plan. ' * 200


def k94(route):
    with Agy((), route) as a:
        a.open()
        a.run('t1', LONG, author='session_request r7 from Ratios (topic-ratios)')
        given = next(t for t in history(a) if 'Please review the release plan' in t)
        assert 'Details of the plan. ' * 50 not in given, f'the long request went inline: {len(given)} bytes'
        path = re.search(r'Gateway kept the whole text of this request \((\d+) bytes\) in (\S+)\. ', given)
        assert path, given
        kept = pathlib.Path(path.group(2))
        assert kept.read_text() == LONG and int(path.group(1)) == len(LONG.encode()), 'the file is not the request'
        assert stat.S_IMODE(kept.stat().st_mode) == 0o600, oct(kept.stat().st_mode)
        a.run('t2', 'Short question from a peer', author='conversation:peer')
        assert any('conversation:peer: Short question from a peer' in t for t in history(a))
        person = 'My own words. ' * 200
        a.run('t3', person)
        assert any(person.strip() in t for t in history(a)), "a person's long message did not go whole"


def k94_inline():
    with Agy() as a:
        a.open()
        a.run('t1', LONG, author='session_request r7 from Ratios (topic-ratios)')
        given = ' '.join(history(a))
        assert 'Details of the plan. ' * 200 in ' '.join(given.split('\n    ')), 'a harness that opens no file lost the text'
        assert 'Gateway kept the whole text' not in given, given[:400]
        assert not (a.state / 'requests').exists(), 'a file was made for a harness that cannot read it'
def k96(route):
    with (Muse() if route == 'acp-muse' else Agy((), route)) as a:
        a.open()
        a.run('t1', 'Long work [fixture:compact]')
        told = [e for e in a.seen if e['event'] == 'compacted']
        assert told and told[0].get('turn') == 't1', f'the compaction was not told with its turn: {told}, of {a.seen}'
        if route != 'agy-sdk':  # it says only the end
            began = [e for e in a.seen if e['event'] in ('compacting', 'compacted')][0]
            assert began == {**began, 'event': 'compacting', 'turn': 't1', 'now': True}, f'its start was not told: {a.seen}'
        if route == 'claude-sdk':  # one whose end nobody told hides no later one, in the same process
            a.run('t2', 'Long work [fixture:compact=unsaid]')
            for t in ('t3', 't4'):
                a.run(t, 'Long work [fixture:compact]')
            told = [(e['turn'], e['event']) for e in a.seen if e['event'] in ('compacting', 'compacted') and e['turn'] != 't1']
            assert told == [('t2', 'compacting'), *((t, e) for t in ('t3', 't4') for e in ('compacting', 'compacted'))], told
        prepare, commit = turn('t5', 'And now?')
        prepare['continuity'] = 'Last exchanges with the human:\n- human:1 wrote: Carbon plans [fixture:reply_empty]'
        a.w.send(prepare)
        a.w.send(commit)
        assert answer(a.outcome('t5')), 'a directive quoted by the record was acted on'
        given = next(t for t in history(a) if 'And now?' in t)
        head = '[Gateway record, given again]\nLast exchanges with the human:'
        assert given.startswith(head), given
        assert given.index('[end of the Gateway record]') < given.index('human:1: And now?'), given
        a.run('t6', 'Plain')
        assert 'Gateway record' not in next(t for t in history(a) if 'Plain' in t)


def wait_for(a, found, n):
    """At least `n` of what the adapter told so far."""
    until = time.monotonic() + 10
    while len(found()) < n and time.monotonic() < until:
        a.w.wait('restore_request', 0.2, a.seen)
    assert len(found()) >= n, a.seen
    return found()


def k103(route):
    with Agy((), route) as a:
        a.open()
        assert answer(a.run('t1', 'Work [fixture:compact=sub]'))
        a.run('t2', 'Plain')
        assert not [e for e in a.seen if e['event'] in ('restore_request', 'restored', 'compacting', 'compacted')], a.seen
        record = json.loads(next(a.state.glob('native-*.json')).read_text())
        assert not any(r['parts'] for r in record.get('restored', [])), record['restored']


def k104():
    with Agy((), 'codex') as a:
        a.open()
        for m in turn('t1', 'Long work [fixture:compact=twice]'):
            a.w.send(m)
        for n, back in enumerate(('What was lost', None), 1):
            asks = wait_for(a, lambda: [e for e in a.seen if e['event'] == 'restore_request'], n)
            a.w.send({'op': 'restore', 'request': asks[-1]['request'], **({'continuity': back} if back else {})})
        assert answer(a.outcome('t1'))
        assert len([e for e in a.seen if e['event'] == 'compacted']) == 2, a.seen
        assert len([e for e in a.seen if e['event'] == 'restored']) == 1, a.seen


def why_not(a):
    return [e['why'] for e in a.seen if e['event'] == 'not_restored']


def k102(route):
    lost = '\n'.join(f'- human:1 wrote: line {n} of what was lost' for n in range(560))
    for how in ('ask', 'step'):
        with Agy((), route) as a:
            a.open()
            for m in turn('t1', f'Long work [fixture:compact={how}]'):
                a.w.send(m)
            asked = a.w.wait('restore_request', 10, a.seen)
            assert asked, 'the harness did not ask for what it lost'
            a.w.send({'op': 'restore', 'request': asked['request'], 'continuity': lost})
            assert answer(a.outcome('t1'))
            told = [e for e in a.seen if e['event'] == 'compacted']
            assert len(told) == 1 and told[0].get('turn') == 't1', f'one compaction, told as {told}'
            [taken] = [e for e in a.seen if e['event'] == 'restored']
            [given] = [r['parts'] for r in json.loads(next(a.state.glob('native-*.json')).read_text())['restored']]
            text = '\n'.join(given)
            assert all(f'line {n} of' in text for n in range(560)), len(text)
            assert taken['request'] == asked['request'] and taken['bytes'] > 20_000, taken
            if route == 'codex':
                assert len(given) == 1
            else:
                assert len(given) == 3 and all(len(p.encode()) < 9_800 and f'part {n} of 3' in p for n, p in enumerate(given, 1))
            a.run('t2', 'Plain')
    # Cut before all of it was handed over: no receipt, and the next compaction
    # gets its own whole, also when its last hook comes first.
    with Agy((), route) as a:
        a.open()
        for tid, how, word in (('t1', 'cut', 'EARLIER'), ('t2', 'back', 'LATER')):
            for m in turn(tid, f'Long work [fixture:compact={how}]'):
                a.w.send(m)
            asks = wait_for(a, lambda: [e for e in a.seen if e['event'] == 'restore_request'], int(tid[1]))
            a.w.send({'op': 'restore', 'request': asks[-1]['request'],
                      'continuity': '\n'.join(f'- {word} {n} of what was lost' for n in range(900))})
            assert answer(a.outcome(tid))
            taken = [e['request'] for e in a.seen if e['event'] == 'restored']
            assert taken == ([] if how == 'cut' else [asks[-1]['request']]), (how, taken)
            assert len(why_not(a)) == 1 and 'the turn ended' in why_not(a)[0], why_not(a)
        text = '\n'.join(json.loads(next(a.state.glob('native-*.json')).read_text())['restored'][-1]['parts'])
        assert 'EARLIER' not in text and all(f'LATER {n} of' in text for n in range(900)), len(text)
    with Agy(['--option', 'restore-wait-ms=700'], route) as a:
        a.open()
        a.run('t1', 'Long work [fixture:compact=ask]')  # nobody answers
        assert not [e for e in a.seen if e['event'] == 'restored']
        assert why_not(a) == ['the core did not answer in time'], a.seen
        [r] = json.loads(next(a.state.glob('native-*.json')).read_text())['restored']
        assert r['parts'] == [], r
    if route != 'codex':  # it takes any length
        with Agy((), route) as a:
            a.open()
            for m in turn('t1', 'Long work [fixture:compact=ask]'):
                a.w.send(m)
            asked = a.w.wait('restore_request', 10, a.seen)
            a.w.send({'op': 'restore', 'request': asked['request'], 'continuity': 'x' * 90_000})
            assert answer(a.outcome('t1'))
            assert len(why_not(a)) == 1 and 'too long' in why_not(a)[0], a.seen
            assert not [e for e in a.seen if e['event'] == 'restored']
    # A Stop does not wait for an answer that has not come.
    for stop in ({'op': 'interrupt', 'turn': 't1'}, {'op': 'halt', 'order': 1, 'on': True}):
        with Agy((), route) as a:
            a.open()
            for m in turn('t1', 'Long work [fixture:compact=ask,slow=300]'):
                a.w.send(m)
            assert a.w.wait('restore_request', 10, a.seen), 'the harness did not ask for what it lost'
            began = time.monotonic()
            a.w.send(stop)
            a.outcome('t1')
            assert time.monotonic() - began < 8, 'the Stop waited for the answer'
            assert len(why_not(a)) == 1 and 'stopped' in why_not(a)[0], why_not(a)
            [r] = json.loads(next(a.state.glob('native-*.json')).read_text())['restored']
            assert r['parts'] == [], r


def k110(route):
    """What the adapter keeps for the subagents, turn after turn."""
    beta = {'id': 'beta', 'revision': 'r1', 'status': 'Where it stands.', 'brief': 'The criteria of beta.'}
    with Agy((), route) as a:
        a.open()
        for tid, project in (('t1', beta), ('t2', beta), ('t3', None)):
            prepare, commit = turn(tid, f'Work of {tid} [fixture:subagent]')
            a.w.send({**prepare, **({'project': project} if project else {})})
            a.w.send(commit)
            assert answer(a.outcome(tid))
            [prompt] = [t for t in history(a) if f'Work of {tid}' in t]
            assert ('[Project beta: current context]' in prompt) == bool(project), prompt
            by_hand = 'does not give this to your own subagents' in prompt
            if route != 'acp-antigravity':
                sub = a.record()['subagents'][-1]
                assert not by_hand and ('The criteria of beta.' in sub if project else sub is None), (tid, sub)
            else:
                assert by_hand == bool(project), prompt


def k107(route):
    """The end of a task, read in a run of the harness's own that goes on."""
    with Agy((), route) as a:
        a.open()

        def behind(tid, slow):
            a.run(tid, f'Behind [fixture:background=300,wake_slow={slow}]')
            end = time.time() + 20
            while time.time() < end:
                said = a.w.wait('background', 1, a.seen)
                if said and said.get('reading'):
                    return said, time.time()
            raise AssertionError(f'nobody says that it is read: {a.seen[-6:]}')
        said, at = behind('t1', 1500)
        assert not said.get('told'), said
        [task] = said['reading']
        assert any(t.get('id') == task for e in a.seen for t in e.get('ended', [])), (task, a.seen[-6:])
        then = a.w.wait('background', 20, a.seen)
        assert then and then['told'] == [task] and not then.get('reading'), then
        assert time.time() - at > 1, 'told before the run that read it ended'
        said, _ = behind('t2', 20000)
        [cut] = said['reading']
        n = len(a.seen)
        a.w.send({'op': 'halt', 'order': 1, 'on': True})
        then = a.w.wait('background', 20, a.seen)
        assert then and not then.get('reading'), then
        a.w.wait('background', 1, a.seen)
        assert cut != task and not any(e.get('told') for e in a.seen[n:]), a.seen[n:]


def k119():
    sent, refusal = [], []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            sent.append(json.loads(self.rfile.read(int(self.headers['Content-Length'])))['request']['contents'])
            self.send_response(400 if refusal else 200)
            self.end_headers()
            self.wfile.write(refusal.pop() if refusal else b'')

        def log_message(self, *_):
            pass

    def files():
        return [(len(r['parts']), 'left_out' in r['response'], r['response']['output'])
                for c in sent[-1] for p in c['parts'] if (r := p.get('functionResponse'))]

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    options = (f'upstream=http://127.0.0.1:{server.server_port}', 'project=p', 'user-agent=fixture')
    try:
        with Agy([x for o in options for x in ('--option', o)], 'agy-sdk') as a:
            token = a.state / '.gemini/antigravity-cli/antigravity-oauth-token'
            token.parent.mkdir(parents=True)
            token.write_text(json.dumps({'token': {'access_token': 'x', 'refresh_token': 'x', 'expiry': '2999-01-01T00:00:00Z'}}))
            token.chmod(0o600)
            native = a.open()['native_session']
            assert answer(a.run('t1', 'One [fixture:look=38]')) and files() == [(1, False, 'the file')], files()
            fits = [(0, True, 'the file'), (1, False, 'the file')]
            for tid, text in (('t2', 'Two [fixture:look=38]'), ('t3', 'And now?')):
                got = a.run(tid, text)
                assert answer(got) and files() == fits, (tid, got, files())
            a.open(native)
            assert answer(a.run('t4', 'After a restart')) and files() == fits, files()
            a.open()
            before = len(sent)
            got = a.run('t5', 'Too much [fixture:bulk=70]')
            assert got['result'] == 'uncertain' and len(sent) == before, (got, len(sent))
            assert answer(a.run('t6', 'And then? [fixture:look=1]')) and len(sent) == before + 1, len(sent)
            for tid, body in (('t7', b'remote refused this'), ('t8', b'{"error":{"code":400,"message":"no","status":"INVALID_ARGUMENT"}}')):
                refusal.append(body)
                before, got = len(sent), a.run(tid, 'Once more')
                assert got['result'] == 'uncertain' and len(sent) == before + 1, (tid, got)
            for steps in ('rl', 'r', 'lr', 'rlc'):
                a.open()
                a.run(f'child-{steps}', 'Child [fixture:background=600000,task_type=local_agent]')
                refusal.append(b'{"error":{"code":400,"message":"remote refusal","status":"INVALID_ARGUMENT"}}')
                before, got = len(sent), a.run(steps, f'Crossed [fixture:crossed={steps}]')
                assert got['result'] == 'uncertain' and len(sent) == before + 1, (steps, got)
    finally:
        server.shutdown()
        server.server_close()


def k120():
    with Agy((), 'agy-sdk') as a:
        a.open()
        a.run('t1', 'First [fixture:background=4000]')
        assert a.run('t2', 'Second [fixture:fails_waiting=1]')['reason'] == 'busy'
        assert answer(a.run('t3', 'Next'))
        a.until('the end of the task', lambda: a.w.wait('background', 0.2, a.seen) and any(e.get('ended') for e in a.seen))
        ended = [t['status'] for e in a.seen for t in e.get('ended', [])]
        assert ended == ['completed'], ended


def k97(route):
    objective = 'Ship one release for all topics, with the planner and executor the human chose'
    with Agy((), route) as a:
        a.open()
        a.w.send(goal(1, objective))
        assert a.w.wait('goal_synced', 10), 'goal not synced'

        def go_on(tid):
            asked = a.w.wait('continuation_request', 10, a.seen)
            assert asked, 'the adapter did not ask to continue'
            a.w.send({'op': 'continuation', 'request': asked['request'],
                      'decision': {'decision': 'continue', 'turn': tid}})
            a.outcome(tid)
            return [t for t in history(a) if 'Continue working on the goal' in t][-1]

        a.run('t1', 'Start')
        assert objective in go_on('c1'), 'the first continuation lacks the objective'
        lean = go_on('c2')
        assert objective not in lean and '(revision 1)' in lean and 'goal_get' in lean, lean
        asked = a.w.wait('continuation_request', 10, a.seen)
        a.w.send({'op': 'continuation', 'request': asked['request'], 'decision': {'decision': 'refuse', 'reason': 'busy'}})
        a.run('t2', 'Work on [fixture:compact]')
        assert objective in go_on('c3'), 'after a compaction the objective was not given again'
        assert objective not in go_on('c4')
        # Also after one that was given back at once, which may have cut the goal.
        asked = a.w.wait('continuation_request', 10, a.seen)
        a.w.send({'op': 'continuation', 'request': asked['request'], 'decision': {'decision': 'refuse', 'reason': 'busy'}})
        for m in turn('t5', 'Work on [fixture:compact=ask]'):
            a.w.send(m)
        lost = a.w.wait('restore_request', 10, a.seen)
        a.w.send({'op': 'restore', 'request': lost['request'], 'continuity': 'The goal, cut.'})
        a.outcome('t5')
        assert [e for e in a.seen if e['event'] == 'restored']
        assert objective in go_on('c7'), 'a goal given back with a compaction passed for the goal itself'
        assert objective not in go_on('c8')
        asked = a.w.wait('continuation_request', 10, a.seen)
        a.w.send({'op': 'continuation', 'request': asked['request'], 'decision': {'decision': 'refuse', 'reason': 'busy'}})
        a.w.send(goal(2, 'A new objective'))
        assert a.w.wait('goal_synced', 10), 'goal not synced'
        a.run('t3', 'Next')
        assert 'A new objective' in go_on('c5'), 'a new revision was not given in full'


def k83():
    seen = set()
    for how in ('sends=a.txt', 'sends=a.txt,slow=1600,deaf', 'hold,sends=a.txt,early'):
        for option in ('die-before-save', 'die-at-save'):
            for n in range(3, 9):
                with Agy(['--option', f'{option}={n}'], 'claude-sdk') as a:
                    native = a.open().get('native_session')
                    if not native:
                        continue
                    try:
                        a.submit('t1', f'Work [fixture:{how}]')
                        if 'sends=a.txt' != how:
                            time.sleep(1)
                            a.w.send({'op': 'interrupt', 'turn': 't1'})
                    except BrokenPipeError:
                        pass
                    try:
                        a.w.p.wait(3)
                    except subprocess.TimeoutExpired:
                        continue  # it wrote less often than this
                    got = a.open(native, [], recovering=['t1'])['recovered'][0]['outcome']
                    a.watch(0.3)
                    told = {e['id'] for e in a.seen if e['event'] == 'late_text'}
                    sent = len((got or {}).get('files', []))
                    stopped = how != 'sends=a.txt'
                    assert (sent, len(told)) == ((0, 0) if not got else (0, 1) if stopped else (1, 0)), (how, option, n, got, a.late())
                    seen.add((how, bool(got)))
    assert len(seen) == 6, f'not every side of the outcome was reached: {seen}'


def k84():
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files import CHAT, THREAD, Rig, wait
    route = 'claude-sdk'
    with Rig(adapter={'program': program(TARGET, route), 'profile': 'sdk', 'args': adapter_args(route)}) as x:
        asked = x.say('Make it [fixture:sends=model.glb]')
        [got] = wait('the document', lambda: x.files('model.glb'))
        assert got['file'][1] == 'model/gltf-binary' and got['file'][2].startswith(b'model.glb of '), got
        assert (got['chat_id'], got['message_thread_id'], got['reply_parameters']['message_id']) == (CHAT, THREAD, asked)
        assert [m['x_method'] for m in x.bot.sent] == ['sendMessage', 'sendDocument'], x.bot.sent
        wait('its receipt', lambda: x.delivery('model.glb') == 'published')
        x.say('Missing [fixture:sends=none.glb?]')
        [told] = wait('the notice', lambda: x.texts('Not sent. none.glb'))
        x.say('Work [fixture:slow=3200,deaf,sends=half.glb]')
        wait('the file', lambda: (x.root / 'entry' / 'workspace' / 'half.glb').exists())
        time.sleep(0.4)
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: not any(t['state'] == 'running' for t in x.observe()['turns']))
        x.restart()
        x.say('/resume', control={'command': '/resume', 'args': ''})
        x.say('Anything else?')
        wait('the next answer', lambda: x.texts('Anything else?'))
        # A stopped conversation is told nothing until it goes on.
        wait('the notice', lambda: x.texts('half.glb is ready in the workspace'))
        counts = len(x.writes('model.glb')), len(x.writes('half.glb')), len(x.texts('half.glb is ready')), len(x.texts('<daimon-file>'))
        assert counts == (1, 0, 1, 0), (counts, x.bot.sent)


def k101(route):
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files import Rig, wait
    with Rig(adapter={'program': program(TARGET, route), 'profile': ROUTES[route][1], 'args': adapter_args(route)}) as x:
        def opened(what):
            x.say(f'Go on [fixture:person={what}/the site cannot go up]')
            [text] = wait(f'{what} is shown', lambda: x.texts(f'«{what}»: the site cannot go up'))
            rest()
            return re.search(r'commission (\S+),', text)[1]

        def rest():
            wait('at rest', lambda: all(t['state'] == 'finished' for t in x.observe()['turns']))

        def pending(args, start):
            before = len(x.texts(start))
            x.say(f'/pending {args}'.strip(), control={'command': '/pending', 'args': args})
            return wait(f'/pending {args}', lambda: x.texts(start)[before:])[0]

        def state(item):
            [c] = [c for c in x.observe()['consultations'] if c['id'] == item]
            return c['commission']['state']

        def given(needle):
            return sum(needle in h['text'] for p in (x.root / 'entry' / 'adapter').glob('native-*.json')
                       for h in json.loads(p.read_text())['history'])
        pay, name = opened('Pay the domain'), opened('Choose a name')
        assert (state(pay), state(name)) == ('blocked', 'blocked')
        x.restart()
        listed = pending('', 'Waiting for you in Files')
        numbers = [re.search(r'- (\S+)\. ' + what, listed)[1] for what in ('Pay the domain', 'Choose a name')]
        assert listed.startswith('Waiting for you in Files: 2\n') and pay.endswith(numbers[0]), listed
        x.say(f'On commission {pay}, which is still open [fixture:report=done:they paid]')
        wait('the tool closed it', lambda: state(pay) == 'done')
        rest()
        pending(f'done {numbers[1]}', f'Taken off your list: {numbers[1]}. Choose a name.')
        assert state(name) == 'done'
        for text in ('And now', 'And then'):
            x.say(text)
            wait(f'{text} was read', lambda text=text: given(text))
            rest()
        assert given(f'took off their list, as done: commission {name}, «Choose a name»') == 1, 'not told once'
        assert pending('', 'Waiting for you in Files').startswith('Waiting for you in Files: 0\n')


def k62():
    with Muse() as a:
        a.open()
        a.submit('t1', 'Work [fixture:slow=1500]')
        time.sleep(0.6)
        for attempt, files in (('s1', [{'name': 'photo.jpg', 'media_type': 'image/jpeg', 'bytes': 1, 'digest': 'sha256:0'}]), ('s2', [])):
            request = steer('t1', attempt, 'Look')
            request['input']['attachments'] = files
            a.w.send(request)
        a.outcome('t1')
        acks = {e['attempt']: e['ack'] for e in a.seen if e['event'] == 'steered'}
        assert acks == {'s1': 'declined', 's2': 'incorporated'}, acks


def k63():
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files_in import PNG, In, kept_bytes, wait
    route = 'acp-antigravity'
    with In(adapter={'program': program(TARGET, route), 'profile': 'antigravity', 'args': adapter_args(route)}) as x:
        x.send('p1', PNG, 'photo', caption='What is this?')
        x.send('v1', b'good morning')
        wait('both answers', lambda: x.texts('What is this?') and [t for t in x.texts('good morning') if 'Reply' in t])
        [record] = (x.root / 'entry' / 'adapter').glob('native-*.json')
        seen = [image for p in json.loads(record.read_text())['prompts'] for image in p['images']]
        assert seen == [['image/png', hashlib.sha256(PNG).hexdigest()]], seen
        picture, voice = x.originals()
        assert picture['attachments'][0]['media_type'] == 'image/png', picture
        # The clip is the session's all the same, by its path (#1844).
        assert kept_bytes(voice) == b'good morning' and voice['text'].startswith('good morning\n'), voice
        sent = str(x.send('a1', b'a song', 'audio'))
        wait('the kept song', lambda: x.texts('📎 audio · '))
        [song] = wait('the song', lambda: [o for o in x.originals() if o['return_address']['message'] == sent])
        assert kept_bytes(song) == b'a song' and not x.texts('was not read'), (song, x.bot.sent)
        assert x.asked() == ['good morning'] and x.bot.downloads == ['p1', 'v1', 'a1'], (x.asked(), x.bot.downloads)
        for file_id, body, kind, why in (('w', b'x', 'webp', 'takes no such picture'), ('g', b'GIF89a', 'png', 'not the picture it says'),
                                         ('l', b'x' * (5 << 20), 'png', 'over 4 MB')):
            sent = str(x.send(file_id, body, 'document', file={'mime_type': 'image/' + kind}))
            [o] = wait(why, lambda: [o for o in x.originals() if o['return_address']['message'] == sent])
            assert why in o['text'] and kept_bytes(o) == body, o
        [record] = (x.root / 'entry' / 'adapter').glob('native-*.json')
        seen = [image for p in json.loads(record.read_text())['prompts'] for image in p['images']]
        assert seen == [['image/png', hashlib.sha256(PNG).hexdigest()]], seen


def k64():
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files_in import In, wait
    with In(adapter={'program': program(TARGET, 'claude-sdk'), 'profile': 'sdk', 'args': adapter_args('claude-sdk')}) as x:
        def named(body):
            path = x.root / 'entry' / 'attachments' / hashlib.sha256(body).hexdigest()
            return x.texts(str(path)) if path.exists() and path.read_bytes() == body else []

        x.send('v1', b'good morning')
        wait('the words and the clip', lambda: [t for t in named(b'good morning') if 'good morning' in t])
        x.send('v2', b'a long story', file={'duration': 200})
        wait('the long clip', lambda: named(b'a long story'))
        x.send('a1', b'a song', 'audio')
        wait('the song', lambda: named(b'a song'))
        x.say('Work [fixture:slow=4000]')
        wait('the turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        x.send('v3', b'and this')
        [answer] = wait('the steered clip', lambda: named(b'and this'))
        assert 'Reply: ' in answer and 'Work' in answer, answer
        assert x.asked() == ['good morning', 'and this'], x.asked()

    with Agy(route='claude-sdk') as a:
        a.extra = ['--option', f'attachments={a.root}']
        a.open()
        gone = {'name': 'voice.ogg', 'media_type': 'audio/ogg', 'bytes': 1, 'digest': 'sha256:' + '0' * 64}
        assert a.run('t1', 'Never sent', [gone]) == UNAVAILABLE and a.answers('t2'), a.seen


def shown(route, pictures):
    """What a harness that opens files gets of pictures. `pictures` reads, from
    the fixture's record, what it was shown of them."""
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files_in import JPEG, PNG, In, wait
    large = PNG + bytes(5 << 20)
    webp, gif = b'RIFF\0\0\0\0WEBP picture', b'GIF89a picture'
    with In(adapter={'program': program(TARGET, route), 'profile': ROUTES[route][1], 'args': adapter_args(route)}) as x:
        def kept(body, end):
            return x.root / 'entry' / 'attachments' / (hashlib.sha256(body).hexdigest() + end)

        def named(body, end):
            path = kept(body, end)
            return x.texts(str(path)) if path.exists() and path.read_bytes() == body else []

        x.send('p1', JPEG, 'photo', caption='What is this?')
        [answer] = wait('the answer', lambda: named(JPEG, '.jpg'))
        assert 'What is this?' in answer, answer
        # A tool changed it in place; the same picture is sent again.
        kept(JPEG, '.jpg').write_bytes(JPEG[::-1])
        x.send('p1', JPEG, 'photo', caption='Once more')
        wait('the picture as it was sent', lambda: [t for t in named(JPEG, '.jpg') if 'Once more' in t])
        for n, (body, kind, end) in enumerate(((gif, 'image/gif', '.gif'), (webp, 'image/webp', '.webp'), (large, 'image/png', '.png'),
                                                (b'another', 'image/heic', ''), (b'not one', 'image/png', ''))):
            x.send(f'd{n}', body, 'document', file={'mime_type': kind})
            wait(kind, lambda: named(body, end))
        x.say('Work [fixture:slow=4000]')
        wait('the turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        x.send('p2', PNG, 'photo')
        [answer] = wait('the steered picture', lambda: named(PNG, '.png'))
        assert 'Reply: ' in answer and 'Work' in answer, answer
        [record] = (x.root / 'entry' / 'adapter').glob('native-*.json')
        record = json.loads(record.read_text())
        pictures(record, [(JPEG, 'image/jpeg', kept(JPEG, '.jpg'))] * 2 + [(gif, 'image/gif', kept(gif, '.gif')),
                          (webp, 'image/webp', kept(webp, '.webp')), (large, 'image/png', kept(large, '.png')),
                          (PNG, 'image/png', kept(PNG, '.png'))])


def k99(route):
    """A recording over 20 MB, which only a local Bot API gives, reaches Codex
    and Claude through the production entry: one the harness is not given as
    is (Codex takes no sound; nobody is given one over 50 MB) is kept in the
    workspace's incoming/ and named in its message, never given as is; one Claude
    is given goes as before, by its path (#1844, #1830)."""
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_files_in import BIG, HUGE, Local, kept_bytes, wait
    audio = {'mime_type': 'audio/mp4', 'duration': 3600}
    with Local(adapter={'program': program(TARGET, route), 'profile': ROUTES[route][1], 'args': adapter_args(route)}) as x:
        sent = [(BIG, 'BrainStorm.m4a')] + ([(HUGE, 'Long talk.m4a')] if route != 'codex' else [])
        for n, (body, name) in enumerate(sent):
            x.send(f'a{n}', body, 'audio', file={**audio, 'file_name': name})
            [answer] = wait(name, lambda: [t for t in x.texts(name) if 'Reply' in t], 120)
            [file] = x.originals()[n]['attachments']
            if route != 'codex' and len(body) <= 50_000_000:
                path = x.root / 'entry' / 'attachments' / hashlib.sha256(body).hexdigest()
                assert 'kept_at' not in file and path.read_bytes() == body and str(path) in answer, (file, answer)
            else:
                assert kept_bytes(x.originals()[n]) == body and file['kept_at'] in answer, (file, answer)
                assert 'Gateway attached a file' not in answer, answer
                assert x.texts(f'📎 {name} · '), x.bot.sent
        assert not x.texts('was not read') and x.bot.looked_up == [], (x.bot.sent, x.bot.looked_up)


def k65():
    def blocks(record, sent):
        want = [[[kind, hashlib.sha256(body).hexdigest()]] for body, kind, _ in sent if len(body) <= 4 << 20]
        assert len(want) == 5 and list(record['images'].values()) == want, record['images']

    shown('claude-sdk', blocks)
    shown('claude-agent-sdk', blocks)


def k66():
    def local(record, sent):
        assert record['images'] == [[str(path)] for _, _, path in sent], record['images']

    shown('codex', local)


def k67():
    with Muse() as a:
        a.open()
        ledger = a.ws / '.muse-3d-jobs.jsonl'

        def told(job):
            return sum(f'/generated_models/{job}/' in t and 'is ready' in t for _, t in a.late())

        a.submit('t1', 'A chair [fixture:slow=1500,model=chair]')
        end = time.time() + 10
        while not ledger.exists() and time.time() < end:
            time.sleep(0.02)
        time.sleep(0.2)  # its lines are whole
        ledger.chmod(0)
        assert 'files' not in a.outcome('t1')
        ledger.chmod(0o600)
        got = a.run('t2', 'Good morning', author='human:2')
        assert 'files' not in got and told('chair') == 4, (got, a.late())

        idle = ledger.read_text().replace('chair', 'idle')
        with ledger.open('a') as f:
            f.write(idle)
        got = a.run('t3', 'Good evening', author='human:2')
        assert 'files' not in got and told('idle') == 4, (got, a.late())

        with ledger.open('a') as f:
            f.write('{"schema": "other"}\n' * 120_000)  # over 2 MiB
            f.write(idle.replace('idle', 'last'))
        got = a.run('t4', 'A table [fixture:model=table]', author='human:2')
        assert [f['name'] for f in got['files']] == [n for n, _, _ in package('table')], got
        assert told('last') == 4 and len(a.late()) == 12, a.late()

    for job, emptied in (('table', ''), ('a-longer-name', ''), ('table', 'x\n' * 1000)):
        with Muse() as a:  # emptied between two turns, then as long as it was, or longer
            a.open()
            assert len(a.run('t1', 'A chair [fixture:model=chair]')['files']) == 4
            (a.ws / '.muse-3d-jobs.jsonl').write_text(emptied)
            got = a.run('t2', f'And this [fixture:model={job}]', author='human:2')
            assert [f['name'] for f in got.get('files', [])] == [n for n, _, _ in package(job)] and not a.late(), (got, a.late())

    with Muse() as a:  # its length is not known when the session opens
        (a.ws / '.muse-3d-jobs.jsonl').symlink_to(a.root / 'nowhere')
        a.open()
        (a.ws / '.muse-3d-jobs.jsonl').unlink()
        got = a.run('t1', 'A chair [fixture:model=chair]')
        assert len(got.get('files', [])) == 4 and not a.late(), (got, a.late())

    with Muse() as a:  # emptied while a turn runs: it is told, for nobody
        a.open()
        ledger = a.ws / '.muse-3d-jobs.jsonl'
        assert len(a.run('t1', 'A chair [fixture:model=chair]')['files']) == 4
        was = ledger.read_text()
        a.submit('t2', 'Wait [fixture:slow=1500]')
        time.sleep(0.5)
        ledger.write_text(was.replace('chair', 'table'))
        got = a.outcome('t2')
        assert 'files' not in got and sum('/table/' in t for _, t in a.late()) == 4, (got, a.late())

    def told(a):
        texts = {e['id']: e['text'] for e in a.seen if e['event'] == 'late_text'}  # sent again until it is settled
        jobs = [re.search('/generated_models/([^/]+)/', t) for t in texts.values()]
        return sorted(m[1] for m in jobs if m)

    def write(a, job, ledger):  # by nobody's turn
        of = json.dumps({'schema': 'daimon-gateway.muse-3d-job/v1', 'jobId': job,
                         'saved': {'primary': {'path': f'{a.ws}/generated_models/{job}/model.glb'}}})
        with ledger.open('a') as f:
            f.write(of + '\n')

    # Another ledger comes in its place while a turn runs: nothing is of that
    # turn, also where there was none when it began.
    for case, back in (('one', os.rename), ('none', os.rename), ('none', shutil.copyfile)):
        with Muse() as a:
            a.open()
            ledger, kept = a.ws / '.muse-3d-jobs.jsonl', a.ws / 'kept'
            for tid, job in (('t1', 'chair'), ('t2', 'shelf')):
                assert len(a.run(tid, f'Make it [fixture:model={job}]')['files']) == 4
            ledger.rename(kept)
            write(a, 'lost', kept)
            a.run('t3', 'Good morning')
            if case == 'one':
                write(a, 'table', ledger)
            a.submit('t4', 'Hello [fixture:slow=1500]', author='human:2')
            time.sleep(0.5)
            back(kept, ledger)
            got = a.outcome('t4')
            assert 'files' not in got and told(a) == ['lost'], (case, got, a.late())
            got = a.run('t5', 'And this [fixture:model=lamp]', author='human:2')
            assert len(got['files']) == 4 and told(a) == ['lost'], (case, got, a.late())

    with Muse() as a:  # what a new ledger had before the prompt is told, once
        a.open()
        ledger = a.ws / '.muse-3d-jobs.jsonl'
        assert len(a.run('t1', 'A chair [fixture:model=chair]')['files']) == 4
        ledger.rename(a.ws / 'old')
        write(a, 'shelf', ledger)
        got = a.run('t2', 'A table [fixture:model=table]', author='human:2')
        assert [f['name'] for f in got['files']] == [n for n, _, _ in package('table')], got
        a.run('t3', 'Good evening')
        assert told(a) == ['shelf'], a.late()

    def files(result):
        return sorted({f['name'].removeprefix('muse-3d-').partition('.')[0].partition('-')[0] for f in result.get('files', [])})

    for back in (os.rename, shutil.copyfile):  # it was never told, and there is no ledger when the turn begins
        with Muse() as a:
            a.open()
            ledger, kept = a.ws / '.muse-3d-jobs.jsonl', a.ws / 'kept'
            a.submit('t1', 'A chair [fixture:slow=1500,model=chair]')
            time.sleep(0.7)
            ledger.chmod(0)
            assert 'files' not in a.outcome('t1')
            ledger.chmod(0o600)
            ledger.rename(kept)
            a.submit('t2', 'Hello [fixture:slow=1500]', author='human:2')
            time.sleep(0.5)
            back(kept, ledger)
            got = a.outcome('t2')
            a.run('t3', 'Good morning')
            assert 'files' not in got and told(a) == ['chair'] * 4, (got, a.late())

    with Muse() as a:  # emptied, and put back in place; also for the next worker
        native = a.open()['native_session']
        ledger = a.ws / '.muse-3d-jobs.jsonl'
        for tid, job in (('t1', 'chair'), ('t2', 'shelf')):
            assert files(a.run(tid, f'Make it [fixture:model={job}]')) == [job]
        was = ledger.read_text()
        ledger.write_text('')
        a.run('t3', 'Good morning')
        a.submit('t4', 'Hello [fixture:slow=1500]', author='human:2')
        time.sleep(0.5)
        ledger.write_text(was)
        got = a.outcome('t4')
        assert 'files' not in got and not a.late(), (got, a.late())
        ledger.write_text('')
        a.open(native)
        a.run('t5', 'Good evening', author='human:2')
        ledger.write_text(was)
        got = a.run('t6', 'Good night', author='human:2')
        assert 'files' not in got and not a.late(), (got, a.late())

    with Muse() as a:  # the jobs of two people at once, and one fetched later
        a.open()
        assert files(a.run('t1', 'A chair [fixture:late_model=chair]')) == []
        assert files(a.run('t2', 'A table [fixture:model=table]', author='human:2')) == ['table']
        assert told(a) == ['chair'] * 4, a.late()
        assert files(a.run('t3', 'A shelf [fixture:accepted=shelf]')) == []
        assert files(a.run('t4', 'Is it there? [fixture:check=shelf]', author='human:2')) == ['shelf']
        assert files(a.run('t5', 'And my chair? [fixture:check=chair]')) == ['chair']
        assert told(a) == ['chair'] * 4, a.late()

    with Muse() as a:  # the worker dies in the turn
        native = a.open()['native_session']
        a.submit('t1', 'A chair [fixture:hold,model=chair]')
        time.sleep(0.7)
        a.w.p.kill()
        a.w.p.wait()
        a.open(native, recovering=['t1'])
        assert files(a.run('t2', 'Good morning', author='human:2')) == []
        assert told(a) == ['chair'] * 4, a.late()
        a.open(native)
        assert files(a.run('t3', 'Go on [fixture:check=chair]')) == ['chair']
        assert told(a) == ['chair'] * 4, a.late()


def k100(route):
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k100-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker(route, str(state), 'h', ['--option', 'effort=high'])
    listed = lambda: json.loads((state / 'models.json').read_text())  # noqa: E731
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'not opened'
        runs(w, 't1')
        want = {'codex': ['one', 'two'], 'acp-antigravity': ['gemini-4-carbon', 'gemini-4-neon', 'gemini-4-neon-high']}.get(
            route, ['fixture-one', 'one', 'two'])
        end = time.time() + 10
        while not set(want) <= set(listed()['models']) and time.time() < end:
            time.sleep(0.05)
        got = listed()
        assert set(want) <= set(got['models']) and got['harness'] == 'h', got
        assert route == 'acp-antigravity' or set(got['models']) == set(want), got
        if route == 'codex':
            record = json.loads(next(state.glob('native-*.json')).read_text())
            assert record['efforts'] == ['high'], record['efforts']
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k69():
    def registry(path, **families):
        text = 'schema = "daimon.model-registry/v1"\n'
        for family, model in families.items():
            text += f'[families."{family.replace("_", ":")}"]\nmodel = "{model}"\n'
        path.write_text(text)

    for route, family, models in (('claude-sdk', 'openai_kit', ('one', 'two')),
                                  ('codex', 'openai_kit', ('one', 'two')),
                                  ('acp-antigravity', 'google_kit', ('gemini-4-neon', 'gemini-4-carbon'))):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k69-'))
        state, ws, host = root / 'state', root / 'ws', root / 'registry.toml'
        ws.mkdir()

        def record():
            return json.loads(next(state.glob('native-*.json')).read_text())

        def used():
            if route == 'codex':
                return record()['models'][-1]
            if route.startswith('claude'):
                argv = json.loads((state / 'claude-argv.json').read_text())
                return argv[argv.index('--model') + 1]
            return record()['prompts'][-1]['config']['model']

        registry(host, **{family: models[0]})
        options = ['--option', f'model={family.replace("_", ":")}', '--option', f'model-registry={host}']
        w = Worker(route, str(state), 'h', options)
        try:
            w.send(open_req(str(ws)))
            assert w.wait('opened', 30), f'{route}: not opened'
            runs(w, 't1')
            assert used() == models[0], f'{route}: {used()}'
            registry(host, **{family: models[1]})
            runs(w, 't2')
            assert used() == models[1], f'{route}: {used()}'
            # What the entry's /status says the harness runs with.
            told = json.loads((state / 'model.json').read_text())
            assert told['model'] == models[1], f'{route}: {told}'
            host.unlink()
            for request in turn('t3', 'To whom?')[:1]:
                w.send(request)
            got = w.wait('outcome', 10)
            assert got and got['result']['result'] == 'refused_before_work', f'{route}: {got}'
            assert len(record()['history']) == 2, f'{route}: it was submitted'
            w.close()
            w = Worker(route, str(state), 'h', options)
            w.send(open_req(str(ws)))
            got = w.wait('open_failed', 30)
            assert got and family.replace('_', ':') in got['reason'], f'{route}: {got}'
        finally:
            w.close()
            own_processes.end(root)
            shutil.rmtree(root, ignore_errors=True)
    # Antigravity, one adapter open: the model and its effort as `agy models`
    # names them hold before each prompt; one agy does not offer runs nothing.
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k69-'))
    state, ws, host = root / 'state', root / 'ws', root / 'registry.toml'
    ws.mkdir()
    options = ['--option', 'model=google:kit', '--option', f'model-registry={host}']
    w = Worker('acp-antigravity', str(state), 'h', options)
    try:
        def prompts():
            return json.loads(next(state.glob('native-*.json')).read_text())['prompts']

        registry(host, google_kit='gemini-4-neon-high')
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'antigravity: not opened'
        lost = None  # the agent applies a setter but answers with an error
        sequence = (('t1', 'gemini-4-neon-high', ('gemini-4-neon', 'high')),
                    ('t2', 'gemini-4-neon-low', ('gemini-4-neon', 'low')),
                    ('t3', 'gemini-4-neon-xhigh', None),
                    ('t4', 'gemini-4-carbon-low', ('gemini-4-carbon', 'low')),
                    # Refused across models (the model is set at once), then
                    # back: with the same effort and with another.
                    ('t5', 'gemini-4-neon-xhigh', None),
                    ('t6', 'gemini-4-carbon-low', ('gemini-4-carbon', 'low')),
                    ('t7', 'gemini-4-neon-xhigh', None),
                    ('t8', 'gemini-4-carbon-high', ('gemini-4-carbon', 'high')),
                    ('t9', 'gemini-4-neon-high', ('gemini-4-neon', 'high')),
                    ('ta', 'gemini-4-carbon-xhigh', None),
                    ('tb', 'gemini-4-neon-high', ('gemini-4-neon', 'high')),
                    # A setter whose effect is not known: confirmed again.
                    ('tc', 'gemini-4-neon-low', 'lost'),
                    ('td', 'gemini-4-neon-high', ('gemini-4-neon', 'high')))
        ran = 0
        for tid, model, want in sequence:
            registry(host, google_kit=model)
            if want == 'lost':
                lost = state / 'config-answer-lost-once'
                lost.touch()
            for r in turn(tid, 'Hello'):
                w.send(r)
            got = w.wait('outcome', 30)
            assert got and got['turn'] == tid, f'{tid}: {got}'
            if want in (None, 'lost'):
                assert got['result']['result'] == 'refused_before_work', f'{tid}: {got}'
                assert len(prompts()) == ran, f'{tid}: it was submitted'
                continue
            ran += 1
            assert got['result']['result'] == 'completed', f'{tid}: {got}'
            assert len(prompts()) == ran, f'{tid}: {len(prompts())} prompts'
            config = prompts()[-1]['config']
            assert (config['model'], config['thought_level']) == want, f'{tid}: {config}'
        assert lost and not lost.exists(), 'the lost answer never happened'
    finally:
        w.close()
        own_processes.end(root)
        shutil.rmtree(root, ignore_errors=True)


def k80():
    for route in ('claude-sdk', 'claude-agent-sdk'):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k80-'))
        state, ws = root / 'state', root / 'ws'
        ws.mkdir()
        w = Worker(route, str(state), route)
        try:
            w.send(open_req(str(ws)))
            assert w.wait('opened', 30), f'{route}: not opened'
            runs(w, 't1')
            argv = ' '.join(json.loads((state / 'claude-argv.json').read_text())).replace('=', ' ')
            assert '--disallowedTools Artifact,ArtifactData,ArtifactComments,ArtifactCheck' in argv, f'{route}: {argv}'
        finally:
            w.close()
            own_processes.end(root)
            shutil.rmtree(root, ignore_errors=True)


def k95(route, extra=()):
    """Native capabilities stay on; only what conflicts with ours is off:
    native memory (DMK), and on Claude the fast mode billed to extra usage.
    Claude's auto-memory stays as it was unless the owner turns it off;
    Codex's sandbox is its own configuration's unless the owner chooses."""
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k95-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker(route, str(state), route, extra=extra)
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), f'{route}: not opened'
        runs(w, 't1')
        options = ' '.join(extra)
        if route == 'codex':
            params = json.loads((state / 'codex-thread-params.json').read_text())
            assert params['features']['memories'] is False, params
            assert params['features']['external_agent_memory_import'] is False, params
            assert params['memories'] == {'generate_memories': False, 'use_memories': False}, params
            assert params['agents.max_depth'] == 2, params
            want = extra[1].split('=', 1)[1] if extra else None
            assert params['sandbox'] == want, f'{options}: {params}'
        else:
            switches = json.loads((state / 'claude-switches.json').read_text())
            assert switches.get('CLAUDE_CODE_DISABLE_FAST_MODE') == '1', switches
            assert switches.get('CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK') == '1', switches
            assert switches.get('CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK') == '1', switches
            argv = json.loads((state / 'claude-argv.json').read_text())
            flat = [x for a in argv for x in (a.split('=', 1) if a.startswith('--settings=') else [a])]
            settings = flat[flat.index('--settings') + 1] if '--settings' in flat else None
            if 'auto-memory=off' in options:
                assert json.loads(settings) == {'autoMemoryEnabled': False, 'autoDreamEnabled': False}, argv
            else:
                assert settings is None, argv
    finally:
        w.close()
        own_processes.end(root)
        shutil.rmtree(root, ignore_errors=True)


def k68_unknown():
    """A record that cannot be read does not say that nobody is there."""
    def as_is(record):  # without the time of reading
        s = record.stat()
        return s.st_ino, s.st_mode, s.st_size, s.st_mtime_ns

    for damage in (lambda r: r.write_bytes(r.read_bytes()[:40]), lambda r: r.chmod(0)):
        def body(a, following, state, damage=damage):
            tree = below(a.p.pid)
            a.p.kill()
            a.p.wait()
            [record] = pathlib.Path(state).glob('adapter-*.owner')
            damage(record)
            as_it_was = as_is(record)
            for recovering in (['t1'], []):
                b = following(recovering)
                seen = []
                got = b.wait('open_failed', 5, seen)
                assert got and record.name in got['reason'], f'opened beside an owner nobody knows: {seen}'
                assert as_is(record) == as_it_was and left(tree), 'it was not left as it is'
            for pid in left(tree):
                os.kill(int(pid), signal.SIGKILL)
            os.utime(record, (1, 1))  # before this boot: nothing it named is alive
            assert following(['t1']).wait('opened', 10), 'a damaged record blocks its session for ever'
            json.loads(record.read_text())
        left_turn('claude-sdk', 'Work [fixture:slow=20000,soak=unknown,deaf]', body)


def k68_unwritten():
    """Who cannot be written down gets no work, and the record stays."""
    def body(a, following, state):
        assert a.wait('outcome', 10)
        [record] = pathlib.Path(state).glob('adapter-*.owner')
        said, tmp = record.read_text(), record.with_suffix('.owner-tmp')
        tmp.mkdir()
        for pid, _ in below(a.p.pid):
            os.kill(int(pid), signal.SIGKILL)
        time.sleep(0.5)
        for request in turn('t2', 'Second'):
            a.send(request)
        out = a.wait('outcome', 10)
        assert out and out['result']['result'] == 'refused_before_work' and record.read_text() == said, out
        a.close()
        b = following([])
        assert b.wait('open_failed', 10) and record.read_text() == said, 'opened with nobody written down'
        tmp.rmdir()
        assert following([]).wait('opened', 10), 'not opened once it can be written'
    left_turn('claude-sdk', 'Work [fixture:slow=300,soak=unwritten]', body)


def folder(path):
    """A folder where a file goes: it can be neither opened nor replaced. What puts the file back."""
    aside = path.with_name(path.name + '-aside')
    if path.exists():
        path.rename(aside)
    path.mkdir()

    def back():
        path.rmdir()
        if aside.exists():
            aside.rename(path)
    return back


def of_session(state, suffix):
    [lock] = pathlib.Path(state).glob('adapter-*.lock')
    return lock.with_suffix(suffix)


def socket_of(state):
    """Where a worker of the session binds once it holds its lock (bridge.rs)."""
    native, h = json.loads(of_session(state, '.json').read_text())['native'], 0xcbf29ce484222325
    for b in (native + str(state)).encode():
        h = (h ^ b) * 0x100000001b3 % (1 << 64)
    local = pathlib.Path(state) / f'b-{h:016x}.sock'
    return local if len(str(local)) < 100 else pathlib.Path(tempfile.gettempdir()) / f'daimon-adapter-{local.name}'


def cut(path):
    whole = path.read_bytes()
    path.write_bytes(whole[:len(whole) // 2])
    return lambda: path.write_bytes(whole)


# What fails as a used session opens, and whether its worker has the session to
# itself by then.
NOT_OPENED = {
    'its lock cannot be opened': (lambda state: folder(of_session(state, '.lock')), False),
    'who had it cannot be read': (lambda state: folder(of_session(state, '.owner')), False),
    'who has it cannot be written': (lambda state: folder(of_session(state, '.owner-tmp')), False),
    'its journal is damaged': (lambda state: cut(of_session(state, '.json')), True),
    'its socket cannot be bound': (lambda state: folder(socket_of(state)), True),
}


def k108(route):
    for what, (breaks, alone) in NOT_OPENED.items():
        def body(a, following, state, what=what, breaks=breaks, alone=alone):
            a.p.kill()
            a.p.wait()
            back = breaks(state)
            b, seen = following(['t1'], stop=True), []
            got = b.wait('open_failed', 10, seen)
            assert got and got['ended'] == alone and not got['waits'], f'{route}, {what}: {seen}'
            if alone:
                out = b.wait('outcome', 5, seen)
                assert out and out['result']['result'] == 'interrupted', f'{route}, {what}: {seen}'
                time.sleep(1)
                assert b.p.poll() is None, f'{route}, {what}: it ended with the session its own'
                b.close()
            else:
                assert b.p.wait(5) == 0, f'{route}, {what}'
                assert b.wait('outcome', 0.5, seen) is None, f'{route}, {what}: {seen}'
            back()
            c = following(['t1'], stop=True)
            assert c.wait('opened', 15), f'{route}, {what}: not opened once it can'
            assert not ends(state), f'{route}, {what}: the turn went on'
            runs(c, 't2')
        left_turn(route, 'Work [fixture:slow=60000,soak=unopened,deaf]', body)

    def held(a, following, state):
        """Somebody its record does not name has the lock: it waits, and says so
        once, also where what the record names is seen to end only after that."""
        tree = below(a.p.pid)
        every(tree, signal.SIGSTOP)
        a.p.kill()
        a.p.wait()
        with open(of_session(state, '.lock'), 'w') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            b, seen = following(['t1'], stop=True), []
            got = b.wait('open_failed', 10, seen)
            assert got and got['waits'] and not got['ended'], f'{route}: {seen}'
            every(tree, signal.SIGKILL)
            assert b.wait('outcome', 6, seen) is None and b.p.poll() is None, f'{route}: {seen}'
            assert not [m for m in seen if m['event'] == 'opened'], f'{route}: {seen}'
        assert b.wait('opened', 15, seen), f'{route}: not opened after the owner: {seen}'
        assert [m['event'] for m in seen].count('open_failed') == 1, f'{route}: {seen}'
        runs(b, 't2')
    left_turn(route, 'Work [fixture:slow=60000,soak=held,deaf]', held)


# Codex's thread, before the adapter hears of it.
FIRST = """#!/usr/bin/env python3
import json, pathlib, subprocess, sys
p = subprocess.Popen([{fixture!r}, *sys.argv[1:]], stdout=subprocess.PIPE)
for line in p.stdout:
    try:
        thread = json.loads(line)['result']['thread']['id']
        pathlib.Path({state!r}, f'adapter-{{thread}}.lock').mkdir(exist_ok=True)
    except (ValueError, KeyError, TypeError):
        pass
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
"""


def k108_new():
    def opens(route, extra=(), before_open=lambda w: None, stays=False, folder_name='state', env=None):
        root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k108-'))
        state, ws = root / folder_name, root / 'ws'
        ws.mkdir()
        if extra == 'first':
            native = root / 'native'
            native.write_text(FIRST.format(fixture=FIXTURE, state=str(state)))
            native.chmod(0o755)
            extra = ('--native', str(native))
        w = Worker(route, str(state), 'h', extra, env=env)
        try:
            assert w.wait('descriptor', 20)
            before_open(w)
            w.send(open_req(str(ws)))
            seen = []
            got = w.wait('open_failed', 20, seen)
            assert got and not got['ended'] and not got['waits'], f'{route}: {seen}'
            if stays:
                for request in turn('t1', 'Not taken'):
                    w.send(request)
                out = w.wait('outcome', 5, seen)
                assert out and out['result']['result'] == 'refused_before_work', f'{route}: {seen}'
                time.sleep(1)
                assert w.p.poll() is None, f'{route}: it ended with the lock its own'
                return got['reason']
            tree = below(w.p.pid)
            assert w.p.wait(10) == 0 and not left(tree), f'{route}: {left(tree)}'
            return got['reason']
        finally:
            w.close()
            own_processes.end(root)
            shutil.rmtree(root, ignore_errors=True)

    def no_more_files(w):
        """It has the files it has, and opens no other."""
        time.sleep(0.5)
        most = max(int(f.name) for f in pathlib.Path(f'/proc/{w.p.pid}/fd').iterdir()) + 1
        resource.prlimit(w.p.pid, resource.RLIMIT_NOFILE, (most, most))
    assert opens('codex', before_open=no_more_files).startswith('bridge: '), 'its own name'
    assert opens('codex', 'first').startswith('lock: '), 'the lock of the thread it got'
    # Claude's id, and so its lock, is known before the harness starts.
    for route in ('codex', 'acp-antigravity', 'claude-sdk', 'claude-agent-sdk'):
        opens(route, ('--native', '/nowhere/harness'), stays=route.startswith('claude'))
        # The socket of a long state directory goes to the temporary one.
        why = opens(route, folder_name='s' * 100, env={'TMPDIR': '/nowhere'}, stays=route.startswith('claude'))
        assert why.startswith('bridge: '), f'{route}: {why}'


def k109(route):
    sys.path.append(str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
    sys.argv[1:] = [f'{TARGET}/daimon-test-entry', f'{TARGET}/daimon-reference-adapter']
    from j_entry_commands import command, topic
    from j_files import Rig, wait

    def counted(root):
        """The adapter, that writes down each start. Its harness says its
        version, and starts nothing else while `refused` is there."""
        args, native = adapter_args(route), root / 'native.sh'
        real = args[args.index('--native') + 1]
        native.write_text(f'#!/bin/sh\nfor a; do case "$a" in version|--version) exec {real} "$@";; esac; done\n[ -e {root}/refused ] && exit 1\nexec {real} "$@"\n')
        native.chmod(0o700)
        path = root / 'adapter.sh'
        path.write_text(f'#!/bin/sh\ncase "$*" in *--check-*) ;; *) date +%s.%N >> {root}/starts;; esac\nexec {pathlib.Path(program(TARGET, route)).resolve()} "$@"\n')
        path.chmod(0o700)
        return {'program': str(path), 'profile': ROUTES[route][1], 'args': [*args, '--native', str(native)]}

    # K108 has every failure; here one of each kind.
    for what, early in (('its lock cannot be opened', True), ('its lock cannot be opened', False), ('its socket cannot be bound', False)):
        breaks, alone = NOT_OPENED[what]
        at = f'{route}, {what}, the Stop {"before" if early else "after"}'
        with Rig(adapter=counted, core={'retry_backoff_ms': 1000}) as x:
            def starts(since=0, x=x):
                return [t for t in map(float, (x.root / 'starts').read_text().split()) if t > since]

            def refused(text, says, x=x):
                command(x, text)
                wait(f'{at}: {text} is answered', lambda: x.texts(says))
            state = x.root / 'entry' / 'adapter'
            x.say('Before')
            wait('the answer', lambda: x.texts('Before'))
            x.say('Work [fixture:slow=60000,deaf]')
            wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
            time.sleep(0.5)
            _, owner = said_of(state)
            x.entry.kill()
            x.entry.wait(10)
            for p in (owner['worker'], *owner['natives']):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(p['pid'], signal.SIGKILL)
            time.sleep(0.5)
            back, since = breaks(state), time.time()
            if early:
                command(x, '/stop')
            x.start()
            wait(f'{at}: it is tried', lambda: starts(since))
            if not early:
                time.sleep(0.7)
                command(x, '/stop')
            if alone:
                wait(f'{at}: stopped, though it cannot open', lambda: topic(x)['stop_state'] == 'stopped', 20)
            else:
                time.sleep(12)
                assert topic(x)['stop_state'] == 'stopping', at
                gaps = [b - a for a, b in zip(starts(since), starts(since)[1:], strict=False)]
                assert 2 <= len(gaps) <= 4 and all(gap > 0.9 * 2 ** n for n, gap in enumerate(gaps)), f'{at}: {gaps}'
                refused('/resume', 'Not resumed')
                refused('/new', 'Not renewed')
            assert not x.texts('Reply: Work'), at
            back()
            wait(f'{at}: stopped', lambda: topic(x)['stop_state'] == 'stopped', 30)
            before = len(starts())
            time.sleep(2)
            assert len(starts()) == before, f'{at}: started while stopped'
            command(x, '/resume')
            wait(f'{at}: resumed', lambda: not topic(x)['stopped'])
            x.say('After')
            wait(f'{at}: the next answer', lambda: x.texts('After'), 40)
            assert sum(t['state'] == 'running' for t in x.observe()['turns']) == 0, at

    def refused_first(root):
        (root / 'refused').touch()
        return counted(root)
    at = f'{route}, a new session that its harness refuses'
    with Rig(adapter=refused_first, core={'retry_backoff_ms': 1000}) as x:
        def starts():
            return [float(t) for t in (x.root / 'starts').read_text().split()]
        x.say('Before')
        wait(f'{at}: tried again', lambda: len(starts()) >= 3, 30)
        gaps = [b - a for a, b in zip(starts(), starts()[1:], strict=False)]
        # The first may be short: what a person writes tries at once.
        assert all(gap > 0.9 for gap in gaps[1:]), f'{at}: {gaps}'
        command(x, '/stop')
        wait(f'{at}: stopped', lambda: topic(x)['stop_state'] == 'stopped', 20)
        time.sleep(1)
        before = len(starts())
        time.sleep(6)
        assert len(starts()) == before and topic(x)['stop_state'] == 'stopped', f'{at}: started while stopped'
        (x.root / 'refused').unlink()
        command(x, '/resume')
        wait(f'{at}: resumed', lambda: not topic(x)['stopped'])
        x.say('After')
        wait(f'{at}: both are answered', lambda: x.texts('Before') and x.texts('After'), 40)
        assert len(starts()) == before + 1, f'{at}: {starts()}'


def unmoved(route, then):
    """A move that the harness never confirms is said; `then` is what is there
    for the way back."""
    with Agy(route=route) as a:
        if route == 'acp-muse':
            a.extra = ['--env', f'HOME={a.root}']
        native = a.open()['native_session']
        assert a.run('t1', 'Hello')['result'] == 'completed', a.seen
        there, away = a.root / 'there#silent', a.root / 'away'
        there.mkdir()
        a.w.send({'op': 'relocate', 'workspace': str(there)})
        if then == 'killed':
            time.sleep(2)
            a.w.p.kill()
            a.w.p.wait(10)
        else:
            if then == 'nowhere':
                time.sleep(1)
                a.ws.rename(away)
            failed = a.w.wait('relocate_failed', 200, a.seen)
            assert failed and failed['workspace'] == str(there) and 'did not' in failed['reason'], (failed, a.seen)
            # Muse opens with its next turn.
            if then == 'nowhere' and route != 'acp-muse':
                lost = a.w.wait('open_failed', 200, a.seen)
                assert lost and str(there) in lost['reason'], (lost, a.seen)
            if then == 'nowhere':
                refused = a.run('t2', 'Nowhere')
                assert (refused['result'], refused['reason']) == ('refused_before_work', 'unavailable'), refused
        if then != 'there':
            if then == 'nowhere':
                away.rename(a.ws)
            assert a.open(native).get('native_session') == native, a.seen
        assert a.run('t3', 'Again')['result'] == 'completed', a.seen
        assert a.record()['workspace'] == str(a.ws) and len(a.record()['history']) == 2, a.record()
        assert not any(e['event'] == 'relocated' for e in a.seen), a.seen


def k114():
    cases = [(r, then) for r in ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-goose', 'acp-antigravity', 'acp-muse')
             for then in ('there', 'nowhere', 'killed')]
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        ran = [(case, pool.submit(unmoved, *case)) for case in cases]
    failed = {case: f'{f.exception()!r:.600}' for case, f in ran if f.exception()}
    assert not failed, failed


def moved(route):
    """The turn after a move works in the new directory, and so does the one
    after the next worker opened."""
    with Agy(route=route) as a:
        if route == 'acp-muse':
            a.extra = ['--env', f'HOME={a.root}']
        native = a.open()['native_session']
        assert a.run('t1', 'Hello')['result'] == 'completed', a.seen
        there = a.root / 'there'
        there.mkdir()
        for at, place in enumerate((there, a.ws, there)):
            relocated(a.w, place, route, a.seen)
            assert a.run(f'm{at}', 'Again')['result'] == 'completed', a.seen
            assert a.record()['workspace'] == str(place) and len(a.record()['history']) == at + 2, a.record()


def k115():
    routes = ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-goose', 'acp-antigravity', 'acp-muse', 'agy-sdk')
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        ran = [(route, pool.submit(moved, route)) for route in routes]
    failed = {route: f'{f.exception()!r:.600}' for route, f in ran if f.exception()}
    assert not failed, failed


def k116():
    for fault in ('no-cwd', 'gone'):
        with Agy(route='codex') as a:
            native = a.open()['native_session']
            assert a.run('t1', 'Hello')['result'] == 'completed', a.seen
            there = a.root / f'there#{fault}'
            there.mkdir()
            [state] = {p.parent for p in a.root.rglob('native-*.json')}
            if fault == 'no-cwd':
                (state / 'no-cwd').touch()
            a.w.send({'op': 'relocate', 'workspace': str(there)})
            failed = a.w.wait('relocate_failed', 60, a.seen)
            assert failed and failed['workspace'] == str(there), (fault, failed, a.seen)
            assert a.run('t2', 'Here')['result'] == 'completed', (fault, a.seen)
            assert a.open(native).get('native_session') == native, (fault, a.seen)
            assert a.run('t3', 'Again')['result'] == 'completed', (fault, a.seen)
            assert not any(e['event'] in ('relocated', 'open_failed') for e in a.seen), (fault, a.seen)


def main():
    only, failed = os.environ.get('KIT_CHECK', ''), []
    part, parts = (int(n) for n in os.environ.get('KIT_PART', '1/1').split('/'))
    assert 1 <= part <= parts, 'KIT_PART is N/OF'
    for at, (name, fn) in enumerate([('K1 a second worker waits for the owner before taking its hooks', k1),
                     ('K2 a journal write failure before sending exposes nothing', k2),
                     ('K2 a journal write failure before a continuation exposes nothing', k2_continuation),
                     ('K3 an unconfirmed Codex goal pause is not synced and grants nothing', k3),
                     ('K4 a long answer is whole and one stopped early says so', k4),
                     ('K5 a steer after the native end is declined and the outcome is kept', k5),
                     ('K6 one of two identical corrections reached Codex: only that one is credited', k6),
                     ('K6 after a restart a correction without an answer is not confirmed by its twin', k6_restart),
                     ('K7 a steer accepted after the native end keeps the one outcome', k7),
                     ('K8 a late answer to an earlier start leaves the next turn alone', k8),
                     ('K9 the owner\'s MCP servers reach Codex, the rest are left out', k9),
                     ('K9 every other profile refuses a list', k9_refused),
                     ('K10 a malformed MCP server list refuses the start', k10),
                     ('K11 the entry\'s health names the MCP servers left out', k11),
                     ('K11 an owner\'s list at the place of a report is left alone', k11_list),
                     ('K11 a harness that cannot start again takes its reports back', k11_again),
                     ('K12 with an owner\'s list Codex starts no MCP server of its own', k12),
                     ('K12c the same server in Codex\'s configuration and the owner\'s list runs once', k12c),
                     ('K12b what Codex leaves out of the owner\'s list is not told to the body', k12b),
                     ('K13 a topic gets its own Home grant only', k13),
                     ('K14 a silent tool keeps its turn alive, silence alone does not', k14),
                     ('K15 text written outside any turn reaches the core once, also if it was away', k15),
                     ('K16 a message whose end is streamed before it is published once', k16),
                     ('K17 an agent that can only be steered is asked for words once, then the core is told', k17),
                     ('K18 a Codex without our hook is steered for its words', k18),
                     ('K20 a thread its last app-server still holds is waited for', k20),
                     ('K20 a thread refused to a new app-server gets no turn before it is resumed', k20_revived),
                     ('K21 a frozen owner keeps its session until somebody ends it, a live one too', k21),
                     ('K22 nothing a dead worker or core left works beside the next worker', k22),
                     ('K22 a copy of a state directory waits for the processes of the original', k22_copy),
                     ('K22 the record of an earlier release: a proven harness is ended, another is waited for', k22_earlier),
                     ('K22 a harness whose number is somebody else\'s by the time it is recorded', k22_reused),
                     ('K23 a Codex approval request is declined', k23),
                     ('K98 only a Codex session\'s own thread speaks, never its subagent\'s', k98),
                     ('K24 a turn whose core died is refused no tool and asked for no words', k24),
                     ('K25 an answer the journal cannot take stays with its worker until it can, or its interrupt', k25),
                     ('K25 the late interrupt of a turn does not cost the answer of the next one', lambda: k25_another('codex')),
                     ('K25 a worker that is not heard any more keeps its answer, and what it said of it', lambda: k25_unheard('codex')),
                     ('K25 a worker that could not finish writing who it is can still be ended', k25_short),
                     ('K31 the owner\'s MCP servers reach Antigravity, and no other\'s tools are allowed', k31),
                     ('K31 nothing is granted before the session is set up', k31_early),
                     ('K31 customizations=none turns agy\'s default customizations off', k31_customizations),
                     ('K26 Antigravity has its identity at system rank, also after a resume', k26),
                     ('K27 Antigravity runs the chosen model and effort', k27),
                     ('K28 Antigravity\'s own turns are published once, with their owner or none', k28),
                     ('K28 a text of its own cut by the adapter\'s end is kept', k28_cut),
                     ('K28 what may be another person\'s report is kept, not answered', k28_private),
                     ('K28 a daemon is forgotten with the process it ran in', k28_restarted),
                     ('K28 what ended with its turn keeps no later answer back', k28_answered),
                     ('K28 what a failed turn left is in doubt until the agent is done with it', k28_failed),
                     ('K28 a message of its own that pauses stays with its turn', k28_gap),
                     ('K28 a prompt that waits when the core dies is kept by its worker', k28_kept),
                     ('K29 Antigravity\'s quota refusal is told with its reset', k29),
                     ('K85 an account that refuses a turn hands it to the next one, once', k85),
                     ('K85 work in the background keeps its account', k85_stays),
                     ('K85 a stopped turn goes to no other account', k85_stopped),
                     ('K85 only the known refusal hands a turn on', k85_evidence),
                     ('K85 another model has its own quota', k85_model),
                     ('K85 an account that could be charged never runs', k85_paid),
                     ('K86 Antigravity\'s words reach the person when its step ends', k86),
                     ('K87 a correction for Antigravity waits for the next turn', k87),
                     ('K88 what agy sends while a setter waits keeps its turn', k88),
                     ('K90 a turn asked to rest is not stopped before the agent took its prompt', k90),
                     ('K91 a daemon allowed between turns keeps a later turn from rest', k91),
                     ('K89 a person\'s correction to Codex is owed its own words', k89),
                     ('K92 the core learns which correction Codex read, in either order', k92),
                     ('K93 each correction Codex read has its own refusals and notice', k93),
                     ('K30 images reach Antigravity', k30),
                     ('K40 Muse has its identity at system rank and runs on the subscription only', k40),
                     ('K41 the owner\'s MCP servers reach Muse, and no others', k41),
                     ('K42 Muse\'s quota refusal is told with its reset only when nothing ran', k42),
                     ('K43 a Muse session past the threshold goes on in a new one', k43),
                     ('K44 images reach Muse and its workspace', k44),
                     ('K45 Muse\'s own turns are published once, and a prompt waits for their end', k45),
                     ('K46 a Muse session still held is waited for, and an approval is denied', k46),
                     ('K47 a Muse session without a turn opens again, a lost one does not', k47),
                     ('K48 a Muse prompt is stopped when nothing runs any more', k48),
                     ('K49 a Muse session is renewed at rest, and its account is kept until it is taken', k49),
                     ('K50 the Muse session in use is never guessed', k50),
                     ('K51 what may be another person\'s report is not a Muse prompt\'s answer', k51),
                     ('K51 what Muse still tells after a restart goes to nobody, and then all get answers', k51_restart),
                     ('K52 Muse opens nothing without the subscription account', k52),
                     ('K54 a harness gets its owner\'s standing identity, the core its name', k54),
                     ('K54 a resumed Codex thread is told its new standing identity once', k54_resumed),
                     ('K54 an invalid standing identity holds nothing and shows in the health', k54_entry),
                     ('K59 what a dying worker never read is known as never given', k59),
                     ('K60 the 3D package of a Muse turn goes out with its outcome', k60),
                     ('K61 a Muse package no outcome can carry is told', k61),
                     ('K62 a message with a picture is not steered', k62),
                     ('K63 a harness gets of a message only what it declares', k63),
                     ('K64 Claude gets where the sound of a message is', k64),
                     ('K65 Claude is shown the pictures of a message', k65),
                     ('K66 Codex is shown the pictures of a message', k66),
                     *((f'K99 {r}: a recording over 20 MB comes and is never dropped', lambda r=r: k99(r))
                       for r in ('codex', 'claude-sdk')),
                     ('K67 a Muse package goes to the turn whose tool gave it', k67),
                     ('K68 a record that cannot be read gives no session away', k68_unknown),
                     ('K68 a harness that cannot be written down gets no work', k68_unwritten),
                     ("K69 a model family is the registry's model at each turn", k69),
                     *((f'K100 {r}: the harness\'s own list of models is reported, and its effort chosen', lambda r=r: k100(r))
                       for r in ('codex', 'claude-sdk', 'claude-agent-sdk', 'acp-antigravity')),
                     *((f'K101 {r}: the report tool opens and closes what waits for the person, also across a restart', lambda r=r: k101(r))
                       for r in ('codex', 'claude-sdk')),
                     ('K70 what may have been given is on the disk before it is given', k70),
                     ('K77 what may have been given is no proof of a native session', k77),
                     ('K78 nothing a dead worker left runs when the next one opens', k78),
                     ('K79 a damaged journal is kept and refused', k79),
                     ("K72 Claude runs the owner's MCP servers and no other", k72),
                     ("K73 the owner's MCP servers go with Claude to another seat", k73),
                     ("K73b a later Claude start without the DMK servers is not told of them", k73b),
                     ("K74 Claude loads the owner's plugins and not the seat's", k74),
                     ("K75 the entry reports the owner's plugins", k75),
                     ("K76 the owner's list is the one of now at each native start", k76),
                     ('K80 Claude cannot publish on claude.ai', k80),
                     *((f'K81 {r}: a file goes out with the turn whose answer names it', lambda r=r: k81(r))
                       for r in ROUTES if r != 'acp-goose'),
                     *((f'K82 {r}: a continuation sends the file it names', lambda r=r: k82(r))
                       for r in ('codex', 'claude-sdk')),
                     *((f'K94 {r}: a long request of another conversation goes by reference', lambda r=r: k94(r))
                       for r in ('codex', 'claude-sdk')),
                     ('K94 a harness that opens no file gets a long request whole', k94_inline),
                     *((f'K96 {r}: a compaction is told, and the record comes first in the next prompt',
                        lambda r=r: k96(r)) for r in ('codex', 'claude-sdk', 'acp-muse', 'agy-sdk')),
                     *((f'K102 {r}: a harness that waits after a compaction is given what it lost, or let go',
                        lambda r=r: k102(r)) for r in ('codex', 'claude-sdk')),
                     *((f'K103 {r}: a subagent that compacts is no compaction of its conversation',
                        lambda r=r: k103(r)) for r in ('codex', 'claude-sdk')),
                     ('K104 Codex: two compactions before the hook of either are two', k104),
                     *((f'K105 {r}: a session that does not open as nobody is signed in is told apart',
                        lambda r=r: k105(r)) for r in ('acp-antigravity', 'acp-muse')),
                     *((f'K106 {r}: a wake-up that ended with the process is told once', lambda r=r: k106(r))
                       for r in ('claude-sdk', 'claude-agent-sdk')),
                     *((f'K107 {r}: an end read in a long run of its own is told as read once that completes',
                        lambda r=r: k107(r)) for r in ('agy-sdk', 'claude-sdk')),
                     *((f'K108 {r}: a worker that cannot open and waits for nobody ends', lambda r=r: k108(r))
                       for r in ('codex', 'claude-agent-sdk', 'acp-antigravity')),
                     ('K108 the same for a new session', k108_new),
                     *((f'K109 {r}: a Stop is confirmed once what kept the next worker from opening is gone',
                        lambda r=r: k109(r)) for r in ('codex', 'claude-agent-sdk', 'acp-antigravity')),
                     *((f"K110 {r}: the conversation's project goes to its subagents", lambda r=r: k110(r))
                       for r in ('codex', 'claude-sdk', 'acp-antigravity')),
                     *((f'K111 {r}: a turn that outlives its core is told what became of its calls', lambda r=r: k111(r))
                       for r in ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-muse')),
                     *((f'K112 {r}: {what}', lambda r=r, fn=fn: fn(r)) for what, fn in (
                         ('a worker whose end was begun is ended by the next one, and no other is', k112),
                         ('a session opens after the one that ended its worker was killed in between', k112_killed),
                         ('the end of a worker its record does not name yet is finished too', k112_unpublished),
                         ('what is no mark of an end ends nobody and is left as it is', k112_not_a_mark),
                         ('the end of a worker that let its lock go is finished', lambda r: k112_life(r, ['lock let go, not gone yet'])))
                       for r in ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-antigravity')),
                     ('K112 codex: an end cut half way is finished in every state of a worker', lambda: k112_life('codex', None)),
                     *((f'K117 {r}: a refused prompt is told next only where the harness keeps it', lambda r=r, k=k: k117(r, k))
                       for r, k in (('claude-sdk', True), ('claude-agent-sdk', True), ('codex', True), ('acp-muse', False))),
                     *((f'K118 {r}: after a refusal the prompt denies no repetition of the person', lambda r=r: k118(r))
                       for r in ('claude-sdk', 'claude-agent-sdk', 'codex')),
                     ('K118 codex: nor their Stop of the turn that was refused', lambda: k118('codex', stopped=True)),
                     *((f'K113 {r}: {what}', lambda r=r, fn=fn: fn(r)) for what, fn in (
                         ('an interrupt ends nobody who has another turn by then', k113_another_turn),
                         ('an interrupt from another session with the same native one ends nobody', k113_another_session),
                         ('a worker with a core is not ended when it could not be seen for a moment', k113_unseen),
                         ('a silent worker keeps its session, and that is said', k113_silent))
                       for r in ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-antigravity')),
                     ('K119 Antigravity SDK: large files looked at never lock their conversation', k119),
                     ('K120 Antigravity SDK: a failed run ends no process with a task behind', k120),
                     *((f'K97 {r}: a goal continuation gives the objective in full only when needed',
                        lambda r=r: k97(r)) for r in ('codex', 'claude-sdk')),
                     ('K121 a Stop after the core died makes no loss of its turn', k121_stopped),
                     ('K121 what was left behind waits for a worker that is heard', k121_unread),
                     ('K114 a move that is not confirmed is said, and the session serves where it was', k114),
                     ('K115 after a move the turns work in the new directory', k115),
                     ('K116 only where Codex says that it has the session confirms a move', k116),
                     ('K83 a crash around an outcome leaves no file untold', k83),
                     ('K84 a file an answer names arrives in the topic, a stopped one is told', k84),
                     *((f"K95 {r} {' '.join(x) or 'by default'}: native capabilities on, native memory and billing off",
                        lambda r=r, x=x: k95(r, x))
                       for r, x in (('claude-sdk', ()), ('claude-agent-sdk', ()),
                                    ('claude-sdk', ('--option', 'auto-memory=off')),
                                    ('claude-agent-sdk', ('--option', 'auto-memory=off')),
                                    ('codex', ()), ('codex', ('--option', 'sandbox=workspace-write'))))]):
        if at % parts != part - 1 or not name.startswith(only):
            continue
        try:
            fn()
            print('PASS', name, flush=True)
        except Exception as ex:  # noqa: BLE001
            failed.append(name)
            print('FAIL', name + ':', ex, flush=True)
            print(traceback.format_exc(), end='', flush=True)
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
