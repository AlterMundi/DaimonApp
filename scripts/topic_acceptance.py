#!/usr/bin/env python3
"""The acceptance report of one conversation for one release: what
`daimon-engine-flag STORE begin KEY new LEASE REPORT` and `assign KEY new
REPORT` ask for before they give a conversation to the new core.

This script only gathers what the binary cannot know, read only:

- use: how often each evidence named in the catalog's `used` cells is found in
  the old engine's store, for this topic, and for the person's commands and
  app, in any topic (what a person does elsewhere is what they will do here).
  Counts only: no text of a message is read out, printed or kept;
- the entry's configuration, for the `set` cells;
- the MCP servers the old engine gives the topic (its Gateway's configuration,
  and the topic's own console profile), against the list of the entry: with one
  that the entry's list lacks, `mcp_servers` is not set, and the server is named.
  A topic that only the echo of the deploy canary ever answered had none, and
  needs no list: the command of its harness's slot says so, not a name. With
  `--next HARNESS`, where the Gateway says that its next turn runs, and an entry
  of that same harness, only its servers are asked for: what it had in another
  one it does not have today either, so the move takes nothing. It is named
  (`left_before`). Without it, or with another one, those of every harness that
  it ever ran on are asked for, and those of the entry's. A server that carries
  the memory is one of the list only if the adapter of the entry says that it
  would give it (`--check-servers`);
- whether the old engine ever gave it a Home publisher (`home_publisher`), from
  that same configuration and its grants, also expired ones: one it never had is
  not lost, so `mcp:home` is then set without one in the entry. What cannot be
  read is `unknown`, never "never";
- whether a topic opens by itself on this host now (`new_topic_door`): what the
  running Gateway and the opener say in the entry's flag store. As the row
  `tg-topic-conversation` says, it is asked of a topic that is born and of one
  that has created topics; the report has the real value, how many were created
  and where that was counted (one it cannot count is asked), and `asked`;
- that the release's commit passed its whole acceptance run on master;
- the person's words: `--word ROW=MESSAGE_ID`, one message for one row. The
  message has to be in the store and written by the entry's human, not
  forwarded. Several rows asked in one numbered message take `--word
  ROW=QUESTION_ID/ANSWER_ID#N`: the first line of the question says "Each number
  decides one row" (or "Cada número decide una sola cosa"), its item N ends in
  `(ROW)`, and the answer is a reply to it, or the first thing answered after it
  with no other numbered message between, with nothing but numbered lines, each
  number once. `--answers DIR/core.sqlite` reads both from a conversation of the
  new core.

`--for birth` is the report of a topic that was born on the new core and has no
entry yet. It moves nothing, so a row not shown does not refuse it; anything else
does, and so does a flag store that says it moved, or the old engine's own store
with anything of it, which the binary reads for itself.

A report speaks for the class of its topic, which the binary computes from the
use above, unless it is the topic's own: with `--own`, or with a `--word`.
`--for common` keeps it as the class of a topic that a person opens now (KEY is
one that does not exist). `--for ID` gives it to the handover ID, in progress.

The binary decides, with the catalog it was built from; this prints its
decision, which says which rows are missing and how to clear each.

  python3 -B scripts/topic_acceptance.py KEY --entry entry.json \\
      --flag PKG/bin/daimon-engine-flag --store OLD_STORE.sqlite3 \\
      --gateway GATEWAY.toml --out REPORT.json [--session TRANSCRIPT.jsonl] \\
      [--for birth|common|HANDOVER] [--own] [--replaces OLD_KEY] [--word ROW=MESSAGE_ID ...] [--record v1-acceptance-record.json]
"""
import argparse
import collections
import contextlib
import datetime
import json
import mmap
import os
import pathlib
import re
import sqlite3
import subprocess
import sys
import tempfile
import textwrap
import time
import tomllib
import unicodedata

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance  # noqa: E402

# A release carries its own, with the files of scripts/topic/release-files.txt: there is no repository there to ask.
RECORD = v1_acceptance.ROOT / 'v1-acceptance-record.json'

MEDIA = ('photo', 'document', 'video', 'audio', 'animation', 'video_note', 'sticker')
# What each evidence counts, `:chat`, `:topic` and `:human` bound. `S` is the
# topic's sessions. An evidence that needs the messages themselves is in seen().
S = '(SELECT id FROM sessions WHERE chat_id = :chat AND thread_id = :topic)'
# The person's app, in any topic: that it was only read leaves no trace.
APP = ("SELECT count(*) FROM conversation_inputs WHERE human_id = :human "
       "AND json_extract(doc, '$.client.surface') NOT IN ('telegram', 'deploy-canary')")
MEASURES = {
    'surface:web': APP,
    'surface:miniapp': APP,
    'surface:voice': 'SELECT count(*) FROM live_context WHERE chat = :chat AND topic = :topic',
    'surface:matrix': f'SELECT (SELECT count(*) FROM interaction_matrix_inbox WHERE entry_session IN {S})'
                      f' + (SELECT count(*) FROM interaction_matrix_requests WHERE entry_session IN {S})'
                      f' + (SELECT count(*) FROM conversation_matrix_publications WHERE entry_session IN {S})'
                      # A public mention in the tribe, also the person's own. One written privately in Telegram is an admission only.
                      f" + (SELECT count(*) FROM conversation_inputs WHERE session_id IN {S} AND json_type(doc, '$.tribu_source') = 'object')",
    'matrix': f'SELECT (SELECT count(*) FROM interaction_matrix_inbox WHERE entry_session IN {S})'
              f' + (SELECT count(*) FROM interaction_matrix_requests WHERE entry_session IN {S})'
              ' + (SELECT count(*) FROM tribu_admissions WHERE chat_id = :chat AND topic_id = :topic)',
    'publication': f'SELECT count(*) FROM conversation_matrix_publications WHERE entry_session IN {S}',
    'general': f"SELECT count(*) FROM topic_publications WHERE session_id IN {S} AND kind LIKE 'portable_general%'",
    'goal': 'SELECT (SELECT count(*) FROM interaction_goal_controls WHERE target_chat = :chat AND target_topic = :topic)'
            ' + (SELECT count(*) FROM gateway_goals WHERE chat_id = :chat AND thread_id = :topic)',
    'goal:other': 'SELECT count(*) FROM interaction_goal_controls WHERE entry_chat = :chat AND entry_topic = :topic'
                  ' AND target_topic != :topic',
    'requests': 'SELECT (SELECT count(*) FROM interaction_session_requests WHERE caller_chat = :chat AND caller_topic = :topic)'
                ' + (SELECT count(*) FROM interaction_session_requests r JOIN interaction_instructions i'
                f' ON i.id = r.target_instruction WHERE i.session_id IN {S})',
    'arbiter': 'SELECT count(*) FROM arbiter_consultations WHERE (caller_chat = :chat AND caller_topic = :topic)'
               ' OR (arbiter_chat = :chat AND arbiter_topic = :topic)',
    'creation': 'SELECT count(*) FROM interaction_creations WHERE entry_chat = :chat AND entry_topic = :topic',
    'workflow': 'SELECT count(*) FROM interaction_workflows WHERE entry_chat = :chat AND entry_topic = :topic',
    'agreements': 'SELECT count(*) FROM team_tasks WHERE chat_id = :chat AND (owner_topic = :topic OR created_by_topic = :topic)',
    'files:out': f"SELECT count(*) FROM topic_publications WHERE session_id IN {S} AND kind = 'artifact'",
}
COMMANDS = v1_acceptance.ROOT / 'src' / 'commands.rs'
KINDS = ('kind:media', 'kind:forward', 'kind:voice', 'kind:quote')
HARNESSES = ('harness:claude', 'harness:codex', 'harness:antigravity', 'harness:muse')
# The harness of each name an entry or the old engine's store gives one.
FAMILIES = {'claude': 'claude', 'claude-sdk': 'claude', 'claude-agent-sdk': 'claude', 'codex': 'codex',
            'antigravity': 'antigravity', 'acp-antigravity': 'antigravity', 'agy-sdk': 'antigravity',
            'muse': 'muse', 'acp-muse': 'muse'}


def measurable(term):
    """Whether this script can say how much one part of a `used` cell is used."""
    return term in ('always', 'none') or term.startswith('mcp:') or term in MEASURES or term in KINDS or term in HARNESSES \
        or re.fullmatch(r'command:[a-z_]+', term) is not None


def open_store(path):
    db = sqlite3.connect(f'file:{pathlib.Path(path).resolve()}?mode=ro', uri=True)
    db.execute('PRAGMA query_only = 1')
    return db


def aliases(source=None):
    """{name: the names of the same command}, from the Gateway's own table:
    the arms of `parse_command` (`"/topic" | "/new-topic" => ...`)."""
    source = COMMANDS.read_text() if source is None else source
    body = re.search(r'^pub fn parse_command\(.*?^}', source, re.M | re.S)
    arms = re.findall(r'^\s*("/[^=\n]*?)(?: if [^=\n]*)? => ', body[0], re.M) if body else []
    out = {}
    for arm in arms:
        names = {n.lower() for n in re.findall(r'"/([^"]+)"', arm)}
        for n in names:
            out[n] = out.get(n, frozenset()) | names
    if len(out) < 20:
        raise ValueError(f'{COMMANDS} has no command table this can read')
    return out


def command_of(text):
    """The command a text gives, read as `normalize_command` (src/telegram.rs)
    does. One that names another bot counts too: too much use, never too
    little."""
    word = (text.split(maxsplit=1) or [''])[0]
    return word.lstrip('/').split('@')[0].lower() if word.startswith('/') else ''


def messages(db, human, chat):
    """(topic, message, forwarded) of what the person sent in the chat."""
    # The engine keeps a forward's origin beside the message, not in it.
    for payload, forwarded in db.execute('SELECT payload_json, coalesce(forwarded_origin_json, legacy_forward_context_json)'
                                         ' FROM incoming_updates'):
        m = json.loads(payload).get('message') or {}
        if (m.get('from') or {}).get('id') == human and (m.get('chat') or {}).get('id') == chat:
            yield m.get('message_thread_id') or 1, m, bool(forwarded or m.get('forward_origin') or m.get('forward_date'))


def seen(db, human, chat, topic):
    """The evidence of the messages: kinds in this topic, commands in any."""
    n, same = dict.fromkeys((*KINDS, 'goal'), 0), aliases()
    answers = []
    for thread, m, forwarded in messages(db, human, chat):
        if command := command_of(m.get('text') or m.get('caption') or ''):
            for name in same.get(command, {command}):
                n[f'command:{name}'] = n.get(f'command:{name}', 0) + 1
            n['goal'] += command == 'goal' and thread == topic
        if thread != topic:
            continue
        answered = m.get('reply_to_message') or {}
        n['kind:media'] += any(m.get(k) for k in MEDIA)
        n['kind:voice'] += bool(m.get('voice'))
        n['kind:forward'] += forwarded
        if m.get('quote') or answered:
            answers.append((answered.get('message_id'), bool(m.get('quote') or answered.get('text') or answered.get('caption'))))
    # In a topic every message answers the topic's first one, a bare id, unless
    # it answers another: the one answered most is that first one.
    first = collections.Counter(i for i, _ in answers).most_common(1)
    n['kind:quote'] = sum(said or i != first[0][0] for i, said in answers)
    return n


def topics_created(db, human, places):
    """How many topics were created from these, and where that is counted: the
    old engine's record of the ones its sessions created, and the person's own
    command. Neither is ever trimmed. What cannot be read is None, not 0."""
    def of_person():
        names = aliases()['topic']
        return sum(command_of(m.get('text') or m.get('caption') or '') in names
                   for chat in {c for c, _ in places} for thread, m, _ in messages(db, human, chat) if (chat, thread) in places)

    counted = {}
    for source, count in (('interaction_creations', lambda: sum(db.execute(MEASURES['creation'], {'chat': c, 'topic': t}).fetchone()[0] for c, t in places)),
                          ('incoming_updates, /topic', of_person)):
        try:
            counted[source] = count()
        except (sqlite3.Error, ValueError, KeyError, OSError):
            counted[source] = None
    return {'count': None if None in counted.values() else sum(counted.values()), 'source': counted}


def recorded(db, chat, topic):
    """The harnesses the old engine recorded for a topic: chosen for it, or the
    one that ran its last turn (None for a turn that does not say)."""
    at = {'chat': chat, 'topic': topic}
    names = {h for (h,) in db.execute(f'SELECT harness FROM new_topic_harness WHERE session_id IN {S}'
                                      f' UNION SELECT execution_harness FROM turns WHERE id = (SELECT max(id) FROM turns WHERE session_id IN {S})', at)}
    # The harness chosen when the topic was created (`empty_profile`).
    for (profile,) in db.execute("SELECT json_extract(doc, '$.context.empty_profile') FROM interaction_creations"
                                 ' WHERE entry_chat = :chat AND topic = :topic', at):
        if profile:
            names.add(json.loads(profile).get('harness', 'codex'))
    return names


def harnesses(db, entry, chat, topic):
    """The `harness:` evidence of one topic: what the old engine recorded, and
    for the entry's own (`entry`) what it serves. One this cannot tell, or has
    no family for, may be any: all count."""
    names = recorded(db, chat, topic)
    if entry:
        names |= {entry['conversation'].get('harness'), *entry.get('adapters', {})}
    if not names or names - set(FAMILIES):
        return set(HARNESSES)
    return {f'harness:{FAMILIES[n]}' for n in names}


def evidence(db, terms, entry, human, chat, topic):
    """`entry`: the configuration of the topic's entry, None for one replaced."""
    found = seen(db, human, chat, topic)
    served = harnesses(db, entry, chat, topic)
    out = {}
    for term in sorted(terms):
        if term in MEASURES:
            out[term] = db.execute(MEASURES[term], {'chat': chat, 'topic': topic, 'human': human}).fetchone()[0] + found.get(term, 0)
        elif term.startswith('harness:'):
            out[term] = int(term in served)
        elif measurable(term):
            out[term] = found.get(term, 0)
        else:
            raise ValueError(f'nothing here measures {term!r}: add it to MEASURES')
    return out


# The old engine's MCP servers with another name in an entry's list. The core
# itself gives the controller (`gateway`); the body's status, a server of its
# own there, is a tool of the foundation's. Codex's own `matrix` is another
# one: it carries the messages of the tribe, and only `matrix_chat` does. So
# does the `tribe_chat` that a console has: the same server of the body.
RENAMED = {'gateway': None, 'hmk': ('hmk', 'dmk', 'dmk_recall'), 'matrix': ('matrix', 'matrix_foundation'),
           'matrix (messages)': ('matrix_chat',), 'tribe_chat': ('matrix_chat',),
           'home_publisher': ('home_publisher', 'home'), 'hmk (writing)': ('dmk_curate',)}
# The fields of a worker's profile that give a server, with its name. The old
# engine's two Claude workers and its Muse one name them alike.
FIELDS = {'sharedDmk': 'hmk', 'matrixFoundation': 'matrix_foundation', 'matrixMessaging': 'matrix_chat',
          'matrixStatusCommand': 'matrix'}
# The same of the worker that runs `agy`, for Antigravity.
AGY_FIELDS = {'sharedMemory': 'hmk', 'matrixMessaging': 'matrix_chat', 'matrixStatusCommand': 'matrix'}
# Servers this cannot name: they count as any, and nothing stands for them.
UNKNOWN = 'unreadable: '
CONSOLES = pathlib.Path.home() / '.config/dm-claude-console/topics.json'
# Where Claude itself logs each MCP server it starts: WORKSPACE/mcp-logs-SERVER/START.jsonl, each line with its session.
MCP_LOGS = pathlib.Path.home() / '.cache/claude-cli-nodejs'


def granted(selection, topic):
    """Whether the topic was given a Home publisher, by the grant that opts it in
    (one that expired says that it had it)."""
    return bool(selection) and (pathlib.Path(selection['grants']) / f'{topic}.json').is_file()


def codex_servers():
    """The MCP servers of this host's own Codex configuration, which every topic on Codex gets."""
    home = pathlib.Path(os.environ.get('CODEX_HOME') or pathlib.Path.home() / '.codex')
    native = tomllib.loads((home / 'config.toml').read_text()).get('mcp_servers', {})
    return {'matrix (messages)' if n == 'matrix' else n for n, server in native.items() if server.get('enabled') is not False}


def agy_servers(home, workspaces):
    """The MCP servers `agy` starts by itself, whoever runs it: those of its user directory and of
    each workspace and the directories above it (docs/core-rewrite-entry.md, "Antigravity")."""
    out = set()
    above = {d for w in workspaces for d in (w, *w.parents)}
    for own in (home / '.gemini/config', *(d / n for d in sorted(above) for n in ('.agents', '_agents'))):
        try:
            text = (own / 'mcp_config.json').read_text()
        except (FileNotFoundError, NotADirectoryError):
            text = ''
        # An empty file is one that `agy` wrote itself: it names none.
        said = json.loads(text) if text.strip() else {}
        out |= {n for n, server in said.pop('mcpServers', {}).items() if server.get('disabled') is not True}
        # As the adapter reads it (`config_servers`): anything else that is not an empty list may start one.
        if any(other != {} for other in said.values()):
            out.add(f'{UNKNOWN}another list of Antigravity')
        plugins = own / 'plugins'
        if (own / 'plugins.json').exists() or plugins.exists() and not (plugins.is_dir() and not any(plugins.iterdir())):
            out.add(f'{UNKNOWN}the plugins of Antigravity')
    return out


def antigravity_servers(db, config, chat, topic):
    """What the old engine gives a topic on Antigravity: only its route through `agy` is read."""
    at = {'chat': chat, 'topic': topic}
    # A turn with no native session never got to run: it was given nothing.
    ran = {scope for harness, scope in db.execute('SELECT DISTINCT execution_harness, execution_native_scope FROM turns'
                                                  f' WHERE native_thread_id IS NOT NULL AND session_id IN {S}', at)
           if FAMILIES.get(harness) == 'antigravity'}
    worker = config.get('interaction', {}).get('antigravity_foreground') or {}
    unread = {f'{UNKNOWN}the own list of antigravity'}
    if worker.get('agy_cli') is not True or not all((scope or '').startswith('agy-cli/') for scope in ran):
        return unread
    try:
        command = worker['worker_command']
        profile = json.loads(pathlib.Path(command[command.index('--profile') + 1]).read_text())
        if profile['adapter'] != 'agy':
            return unread
        sessions = db.execute(f'SELECT id, cwd FROM sessions WHERE id IN {S}', at).fetchall()
        workspaces = {pathlib.Path(w) for w in (profile['cwd'], *(cwd for _, cwd in sessions if cwd))}
        out = {n for field, n in AGY_FIELDS.items() if profile.get(field)} | agy_servers(pathlib.Path(profile['home']), workspaces)
        if any(granted(profile.get('homePublisher'), session) for session, _ in sessions):
            out.add('home_publisher')
        return out
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError):
        return unread  # Never taken as none.


def is_echo(config, family):
    """Whether the slot of a harness runs the echo of the deploy canary (deploy/daimon-deploy/canary_worker.py),
    which starts no MCP server and has no Home publisher. Its command says so, and never the harness's or the topic's name.
    It is of the slot as it is now: a turn that has its own native scope is of a real harness that was there before."""
    slot = config.get('interaction', {}).get(f'{family}_foreground')
    command = slot.get('worker_command') if isinstance(slot, dict) else None
    if not isinstance(command, list) or not all(isinstance(c, str) for c in command) or len(command) < 2:
        return False
    python, *options, script = command
    return bool(re.fullmatch(r'python3?(\.\d+)?', pathlib.Path(python).name)) and set(options) <= {'-B', '-I'} \
        and pathlib.Path(script).parts[-3:] == ('deploy', 'daimon-deploy', 'canary_worker.py')


def only_echo(db, config, chat, topic):
    """Whether the echo is all that ever answered in a topic, and what it has now. The harness it was
    made with counts for nothing then, nor a turn of another one that failed without a word."""
    ran = db.execute(f'SELECT execution_harness, execution_native_scope, status, assistant_text FROM turns WHERE session_id IN {S} ORDER BY id',
                     {'chat': chat, 'topic': topic}).fetchall()
    chosen = db.execute(f'SELECT harness FROM new_topic_harness WHERE session_id IN {S}', {'chat': chat, 'topic': topic}).fetchall()

    def echo(harness, scope=None):
        return scope is None and is_echo(config, FAMILIES.get(harness or 'codex', harness))
    return bool(ran) and echo(*ran[-1][:2]) and all(echo(h) for (h,) in chosen) \
        and all(echo(h, scope) or status == 'failed' and not said for h, scope, status, said in ran)


def ever(db, chat, topic):
    """Every harness that the old engine recorded for a topic, also those of turns before the last one."""
    return recorded(db, chat, topic) | {h for h, in db.execute(f'SELECT DISTINCT execution_harness FROM turns WHERE session_id IN {S}', {'chat': chat, 'topic': topic})}


def old_servers(db, gateway, consoles, chat, topic, goes_on=None, entry=None):
    """The names of the MCP servers the old engine gives a topic, from the
    configuration its workers read. No command, path or credential is kept.
    `goes_on`: in this harness alone. Without it, in every one that it ever had,
    and in the `entry`'s."""
    names = ever(db, chat, topic)
    if not names and not goes_on:
        return set()  # It ran nothing there, and nobody says where it would.
    config, out = tomllib.loads(pathlib.Path(gateway).read_text()), set()
    if only_echo(db, config, chat, topic):
        return out
    names = {goes_on} if goes_on else names | ({entry} if entry else set())
    scopes = db.execute(f'SELECT DISTINCT execution_harness, execution_native_scope FROM turns WHERE session_id IN {S}', {'chat': chat, 'topic': topic}).fetchall()
    # A turn that does not say its harness is of before there was another one.
    for family in sorted({FAMILIES.get(n or 'codex', n) for n in names}):
        if family == 'codex':
            try:
                out |= codex_servers()
            except OSError:
                # It ran Codex, and what it was given is not here to be read: never taken as none.
                out.add(f'{UNKNOWN}the Codex configuration of this host')
            publisher = config['codex'].get('home_publisher')
            if publisher and publisher['chat_id'] == chat and granted(publisher, topic):
                out.add('home_publisher')
            continue
        echo = is_echo(config, family)
        if echo and not any(scope and FAMILIES.get(h or 'codex', h) == family for h, scope in scopes):
            continue
        if family == 'antigravity':
            out |= antigravity_servers(db, config, chat, topic)
            continue
        worker = config.get('interaction', {}).get(f'{family}_foreground') if family in ('claude', 'muse') and not echo else None
        if not worker:
            # Its servers are in the harness's own files, which differ per route.
            out.add(f'{UNKNOWN}the own list of {family}')
            continue
        command = worker['worker_command']
        owner = json.loads(pathlib.Path(command[command.index('--profile') + 1]).read_text())
        for (session,) in db.execute(f'SELECT id FROM sessions WHERE id IN {S}', {'chat': chat, 'topic': topic}).fetchall():
            selected = json.loads(pathlib.Path(consoles).read_text()).get(str(session)) \
                if family == 'claude' and pathlib.Path(consoles).is_file() else None
            profile = json.loads(pathlib.Path(selected).read_text()) if isinstance(selected, str) else owner
            out |= {n for field, n in FIELDS.items() if profile.get(field)} | set(profile.get('mcpServers') or {})
            # `hmk` only reads. Its writer is a command, which the worker names
            # to the model when it has Bash (`sharedDmkWriter`).
            tools = profile.get('hostToolDirectory')
            if profile.get('sharedDmk') and tools and 'Bash' in profile.get('hostTools', ['Bash']) \
                    and os.access(pathlib.Path(tools) / 'dmk', os.X_OK):
                out.add('hmk (writing)')
            if granted(owner.get('homePublisher') if profile is owner else None, session):
                out.add('home_publisher')
    return out


def publishes(name):
    """Whether a server is a Home publisher, by its name, as `mcp:home` reads it."""
    return 'home' in name


def old_publisher(db, gateway, consoles, chat, topic):
    """Whether the old engine's configuration gives, or gave, the topic a Home
    publisher: ([where it does], [what could not be read]). Both empty is
    "never". Read for every harness, not only its last: the Gateway's own
    selection for Codex, the one of each worker's profile, the consoles of its
    sessions, and the grants of each, by which a topic is opted in (one that
    expired says that it had it). No path or credential is kept."""
    gave, unread = [], []

    def look(what, read):
        try:
            if read():
                gave.append(what)
        except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError):
            unread.append(what)

    def grant(selection, name):
        # A directory that is not there says nothing of the grants it had.
        return bool(selection) and f'{name}.json' in os.listdir(selection['grants'])

    config = tomllib.loads(pathlib.Path(gateway).read_text())
    at = {'chat': chat, 'topic': topic}
    ran = recorded(db, chat, topic) | {h for (h,) in db.execute(f'SELECT DISTINCT execution_harness FROM turns WHERE session_id IN {S}', at)}
    ran = {FAMILIES.get(h or 'codex', h) for h in ran}
    sessions = [s for (s,) in db.execute(f'SELECT id FROM sessions WHERE id IN {S}', at)]
    codex = config.get('codex', {}).get('home_publisher')
    look("the Gateway's grant for Codex", lambda: bool(codex) and codex['chat_id'] == chat and grant(codex, topic))
    if 'codex' in ran and not only_echo(db, config, chat, topic):
        look("the host's Codex configuration", lambda: any(map(publishes, codex_servers())))
    for name, worker in sorted(config.get('interaction', {}).items()):
        command = worker.get('worker_command', []) if isinstance(worker, dict) else []
        if '--profile' in command:
            def of_worker(command=command):
                profile = json.loads(pathlib.Path(command[command.index('--profile') + 1]).read_text())
                return any(map(publishes, profile.get('mcpServers') or {})) or any(grant(profile.get('homePublisher'), s) for s in sessions)
            look(f'the profile of {name}', of_worker)
    if 'claude' in ran or pathlib.Path(consoles).exists():
        def of_console():
            selected = json.loads(pathlib.Path(consoles).read_text())
            chosen = [json.loads(pathlib.Path(p).read_text()) for s in sessions if isinstance(p := selected.get(str(s)), str)]
            return any(publishes(n) for profile in chosen for n in profile.get('mcpServers') or {})
        look('the consoles of its sessions', of_console)
    return gave, unread


def not_read(db, sessions, chat, topic):
    """The native sessions of a topic in the old engine that no transcript of
    `sessions` is of (a transcript's file has its session's id), as
    (harness, what it is)."""
    read = {pathlib.Path(p).stem for p in sessions}
    at = {'chat': chat, 'topic': topic}
    # A turn with no native session whose instruction the engine kept as never sent was given nothing.
    phases = {}
    for turn, phase, native in db.execute("SELECT json_extract(doc, '$.local_turn'), phase, json_extract(doc, '$.native_thread')"
                                          f' FROM interaction_instructions WHERE session_id IN {S}', at):
        phases.setdefault(turn, set()).add((phase, native))
    ran = {(FAMILIES.get(h or 'codex', h), native) for turn, h, native in db.execute(
               f'SELECT id, execution_harness, native_thread_id FROM turns WHERE session_id IN {S}', at)
           if native or phases.get(turn) != {('retained_unsent', None)}}
    out = sorted((h, f'the {h} session {native}') for h, native in ran if native and native not in read)
    # Turns that name no session, in a topic with none read.
    if not read and ('claude', None) in ran and not any(h == 'claude' for h, _ in out):
        out.append(('claude', 'a claude session that the store does not name'))
    return out


def naming(path, word):
    """The lines of a file with `word`, without reading the others as text: a long Topic has gigabytes of transcripts."""
    with open(path, 'rb') as f:
        if not os.fstat(f.fileno()).st_size:
            return
        with mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as whole:
            at = whole.find(word)
            while at >= 0:
                end = whole.find(b'\n', at)
                end = len(whole) if end < 0 else end
                yield whole[whole.rfind(b'\n', 0, at) + 1:end]
                at = whole.find(word, end)


def when(text):
    """A time of the old store: ISO, or `@seconds` as the way back writes it. None if it is neither."""
    try:
        return datetime.datetime.fromtimestamp(int(text[1:]), datetime.UTC) if text.startswith('@') \
            else datetime.datetime.fromisoformat(text).astimezone(datetime.UTC)
    except (AttributeError, ValueError, OverflowError, OSError):
        return None


def logged_servers(db, session, chat, topic, known, copies=()):
    """The servers Claude logged for one of its sessions, for when its transcript is not
    here; None if they do not say. Which it called is not there: all count. Those logs
    write a name with `-` for any other mark: it is given as `known` has it. Claude
    deletes them after some weeks, file by file: `copies` are directories like MCP_LOGS,
    kept from before, and what any of them has counts."""
    at = {'chat': chat, 'topic': topic, 'session': session}
    times = [when(t) for start, end in db.execute(f'SELECT started_at, completed_at FROM turns WHERE native_thread_id = :session AND session_id IN {S}', at)
             for t in (start, end or start)]
    if not times or None in times:
        return None
    first, last, near = min(times), max(times), datetime.timedelta(minutes=10)
    found, kept = {}, []
    for file in {f for d in (MCP_LOGS, *copies) for f in pathlib.Path(d).glob('*/mcp-logs-*/*.jsonl')}:
        try:
            began, written = datetime.datetime.strptime(file.stem, '%Y-%m-%dT%H-%M-%S-%fZ').replace(tzinfo=datetime.UTC), file.stat().st_mtime
        except (ValueError, FileNotFoundError):
            continue
        kept.append(written)
        # A process that was there before its first turn may have served it.
        if first - datetime.timedelta(days=1) <= began <= last + near and any(json.loads(line).get('sessionId') == session for line in naming(file, session.encode())):
            name = file.parent.name.removeprefix('mcp-logs-')
            found[name] = min(began, found.get(name, began))
    # Those that begin after its first turn are what is left of them: they do not say it all. Nor do they when
    # its first turn is before the last line of every file there is: others of then were deleted, and one that went on stayed.
    if not found or min(found.values()) > first + near or min(kept) > (first + near).timestamp():
        return None
    named = {re.sub('[^A-Za-z0-9-]', '-', n): n for n in sorted(known)}
    return {named.get(n, n) for n in found if n != 'daimon'}  # as in a transcript: the controller is the core's own


# What Claude answers in the place of a server that it cannot sign in to: no call reached it.
NO_SIGN_IN = re.compile(r'Incompatible auth server\b.*\bdoes not support dynamic client registration')


# What Claude offers in the place of the tools of a server that nobody signed in to: where no other tool of it was ever offered or
# called, none of its own was there. A server may have a tool of its own with such a name (mcp__bank__user__authenticate, or beside others).
SIGN = re.compile(r'mcp__(?:(?!__).)+__(?:complete_authentication|authenticate)')


def refused_calls(file):
    """The calls of a transcript that ended at a sign-in that cannot be made, by their id."""
    out = set()
    for line in naming(file, b'Incompatible auth server'):
        content = (json.loads(line).get('message') or {}).get('content')
        for c in content if isinstance(content, list) else []:
            if isinstance(c, dict) and c.get('type') == 'tool_result' and c.get('is_error') is True:
                said = c.get('content')
                if isinstance(said, list):
                    said = said[0].get('text') if len(said) == 1 and isinstance(said[0], dict) else None
                if isinstance(said, str) and NO_SIGN_IN.match(said.strip()):
                    out.add(c.get('tool_use_id'))
    return out - {None}


def session_servers(path):
    """({server: calls}, {server: calls refused at sign-in}, {server: calls that ask for a sign-in},
    {server: tools offered or called that do not}) of a Claude session's own transcript and its
    subagents': in the first, every MCP server it was ever offered, without the calls of the
    second and the third. Names only."""
    out, refused, signs, own, name, path = {}, {}, {}, {}, re.compile(r'mcp__(.+?)__'), pathlib.Path(path)
    for file in (path, *sorted((path.with_suffix('') / 'subagents').glob('**/*.jsonl'))):
        shut = refused_calls(file)
        for line in naming(file, b'"mcp__'):
            said = json.loads(line)
            offered = (said.get('attachment') or {}).get('addedNames') or []
            content = (said.get('message') or {}).get('content')
            calls = [(c.get('name', ''), c.get('id')) for c in content if isinstance(c, dict) and c.get('type') == 'tool_use'] \
                if isinstance(content, list) else []
            for tool, i, n in [*((t, None, 0) for t in offered if isinstance(t, str)), *((t, i, 1) for t, i in calls)]:
                if m := name.match(tool):
                    asks = bool(SIGN.fullmatch(tool))
                    out.setdefault(m[1], 0)
                    own[m[1]] = own.get(m[1], 0) + (not asks)
                    if n:
                        to = refused if i in shut else signs if asks else out
                        to[m[1]] = to.get(m[1], 0) + 1
    return out, refused, signs, own


def read_entry(path):
    """An entry's configuration, as it will be installed. A staged one (NAME.next) names its files by
    the place where they will be: its list of MCP servers is the one staged beside it, also when an older
    one is installed there."""
    path = pathlib.Path(path)
    entry = json.loads(path.read_text())
    staged = path.name.endswith('.next')
    for adapter in (entry.get('adapter'), *(entry.get('adapters') or {}).values()) if staged else ():
        if isinstance(adapter, dict) and adapter.get('mcp_servers'):
            beside = path.with_name(f'{pathlib.Path(adapter["mcp_servers"]).name}.next')
            if beside.is_file():
                adapter['mcp_servers'] = str(beside)
    return entry


def listed(entry):
    """The names of the entry's own list of MCP servers, for its harness. A
    Home publisher whose custody has no current grant of this topic is not one
    of them: its adapter leaves it out."""
    if 'given' in entry:  # `make` asked once
        return entry['given']
    of_it = [s for s in listed_servers(entry) if opted_in(s, entry)]
    if any(map(carries_memory, of_it)):
        said = offered(entry)
        of_it = [s for s in of_it if not carries_memory(s) or said.get(s.get('name')) == 'configured']
    return [s.get('name', '') for s in of_it]


def listed_servers(entry):
    """What the list has for the entry's harness, whether or not it can be given."""
    path = entry['adapter'].get('mcp_servers')
    if not path or not pathlib.Path(path).is_file():
        return []
    servers = json.loads(pathlib.Path(path).read_text()).get('servers', [])
    if not isinstance(servers, list):
        servers = [{'name': name} for name in servers]
    family = FAMILIES.get(entry['conversation'].get('harness'))
    return [s for s in servers if 'harnesses' not in s or family in s['harnesses']]


def left_words(key, servers):
    """A line for each server that the topic had in another harness than the one it goes on in. A call is told only where one was seen."""
    out = []
    for n, had in servers['left_before'].items():
        for w in had:
            there = f'{n} was given to {key} in {w["harness"]}' if w['ran'] else f'{n} is configured for {key} in {w["harness"]}, where it never had a turn'
            there += (f', where its last turn was on {w["last_turn_there"]}' if w['last_turn_there'] else '') + (f', and was called there {w["calls"]} times' if w['calls'] else '')
            out.append(f'{there}. This conversation already goes on in {servers["next_harness"]}, which does not have it today: this move does not take it, and it is not asked for')
    return out


def carries_memory(server):
    return isinstance(server.get('custody'), dict) and server['custody'].get('kind') == 'dmk_recall'


def offered(entry):
    """{name: its state} of each server of the entry's list, as the adapter that will serve it says it with the checks that it makes before a start
    (`--check-servers`): whose the memory is, whether its binding is of that being and body, and whether it can be run. It starts nothing. Empty if it does
    not say, as one of an earlier release: then nothing is confirmed."""
    adapter, conversation = entry['adapter'], entry['conversation']
    with tempfile.TemporaryDirectory() as d:
        try:
            done = subprocess.run([adapter['program'], '--harness', conversation['harness'], '--profile', adapter['profile'], *adapter.get('args', []), '--state-dir', d,
                                   '--mcp-servers', adapter['mcp_servers'], '--check-servers', conversation['id']],
                                  env={}, cwd=d, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
            said = json.loads(done.stdout) if not done.returncode else {}
            # A profile may be of another harness than the one that the entry names.
            # One that lacks only a verified Matrix body is given when it is, and that is told by itself: a body that the host is starting again is not a server less.
            return {s['name']: 'configured' if s['name'] in said['wait_for_the_body'] else s['state'] for s in said['servers']} if said.get('harness') == FAMILIES.get(conversation['harness']) else {}
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            return {}


def opted_in(server, entry):
    """Whether a server's custody, when it is a Home publisher's, has a current grant of the entry's topic."""
    custody = server.get('custody') or {}
    if custody.get('kind') != 'home_publisher':
        return True
    chat, _, topic = entry['conversation']['id'].partition(':')
    try:
        grant = json.loads((pathlib.Path(custody['grants']) / f'{topic}.json').read_text())
        return str(custody['chat_id']) == chat and grant.get('expires', float('inf')) > time.time()
    except (OSError, ValueError, KeyError, TypeError):
        return False


def left_before(db, gateway, consoles, chat, topic, goes_on, used):
    """The servers that a topic had in the harnesses that it does not go on in: {name: [{harness, ran, calls, last_turn_there}]}. `ran`: it had a turn there;
    without one, it was only configured for it. `used`: the calls of its Claude sessions, None for one that is known only by Claude's own logs. Of another
    harness nobody here counts them, and whether it called one is not said (None)."""
    out, ran = {}, {}
    for harness, at in db.execute(f'SELECT execution_harness, started_at FROM turns WHERE session_id IN {S} ORDER BY id', {'chat': chat, 'topic': topic}):
        family = FAMILIES.get(harness or 'codex', harness)
        ran[family] = when(at) or ran.get(family)
    for family in sorted({FAMILIES.get(n or 'codex', n) for n in ever(db, chat, topic)} - {FAMILIES[goes_on]}):
        calls = used if family == 'claude' else {}
        for n in sorted(old_servers(db, gateway, consoles, chat, topic, family) | {n for n, c in calls.items() if c != 0 and n != 'daimon'}):
            last = ran.get(family)
            out.setdefault(n, []).append({'harness': family, 'ran': family in ran, 'calls': calls.get(n), 'last_turn_there': last and last.date().isoformat()})
    return out


def recalls(entry):
    """Whether the entry gives its harness the being's own memory by the name `dmk_recall`, which it has where Codex has another `dmk` of its own: not any
    server with that name, but one that carries the memory and that its adapter would give (`listed`)."""
    return any(s.get('name') == 'dmk_recall' and carries_memory(s) for s in listed_servers(entry)) and 'dmk_recall' in listed(entry)


def lost(old, new, recalled=False):
    """The servers of `old` that nothing in `new` stands for. `recalled`: `dmk_recall` there is the being's memory (`recalls`), so its `dmk` is not lost."""
    return sorted(n for n in old if not (recalled and n == 'dmk') and (same := RENAMED.get(n, (n,))) and not set(same) & set(new))


def is_arbiter(gateway, chat, topic):
    """Whether the old engine's configuration names it as an arbiter now."""
    config = tomllib.loads(pathlib.Path(gateway).read_text()).get('interaction') or {}
    return config.get('chat_id') == chat and any(a['topic_id'] == topic for a in config.get('arbiter_topics') or [])


def is_set(name, entry, db, human, chat, topic, missing=(), publisher=None, door=None, gateway=None, echo=False, common=False):
    if name.startswith('gateway.'):
        # Of the Gateway, not of the entry: in its `[interaction]`, or for one of its bodies.
        config = tomllib.loads(pathlib.Path(gateway).read_text()).get('interaction') or {}
        return any(t.get(name[8:]) for t in (config, *config.values()) if isinstance(t, dict))
    if name == 'mcp_servers':
        return (bool(listed(entry)) or echo) and not missing
    if name == 'mcp:home' and publisher == 'never':
        return True  # It loses nothing, and its session is told that it has none.
    if name == 'new_topic_door':
        return door['on'] or not door['asked']
    if name.startswith('mcp:'):
        return any(name[4:] in n for n in listed(entry))
    if name == 'arbiter':
        # Only one that is an arbiter in the old engine now has to be one: who asks sets
        # nothing, nor who was one. With no quota it is there and empty.
        return isinstance(entry.get('arbiter'), dict) or not is_arbiter(gateway, chat, topic)
    if name == 'role':
        # Asked of who uses a row of the general's.
        return (entry.get('role') or {}).get('name') == 'general'
    if name == 'adapter.work-record':
        return any(str(a).startswith('work-record=') for a in (entry.get('adapter') or {}).get('args') or [])
    value = entry
    for part in name.split('.'):
        value = value.get(part) if isinstance(value, dict) else None
    if name == 'app_stream' and value and not common:
        # The app reads the topic through its session of the paired human. The common one is no topic
        # that exists: each has its session, asked for here, before its own entry starts.
        return bool(db.execute('SELECT count(*) FROM sessions WHERE chat_id = ? AND thread_id = ? AND creator_user_id = ?',
                               (chat, topic, human)).fetchone()[0])
    return bool(value)


Said = collections.namedtuple('Said', 'topic text own replied')
Said.__doc__ = """A message: `own` if its author wrote it (no forward, no bot in
between), `replied` the message it answers: None, an id, or `OTHER`."""
OTHER = object()


def said(update, topic):
    """What a retained Telegram update says. The Gateway marks what came
    straight from a person as it receives it, and nothing else proves it."""
    m, to = update.get('message') or {}, None
    if r := m.get('reply_to_message'):
        # A reply carries the words it answers. One without them is how every
        # message of a topic names the topic's first one, or answers one with
        # no words: `answered` tells them apart.
        to = (r.get('message_id'), bool(m.get('quote') or r.get('text') or r.get('caption')))
    elif m.get('external_reply') or m.get('quote'):
        to = OTHER
    own = bool(update.get('direct_human_text') or update.get('direct_human_attachment'))
    return Said(topic or 1, m.get('text') or m.get('caption') or '', own, to)


def old_texts(db, human, chat):
    """What the person wrote in the chat, and what the daimon sent there."""
    theirs = {}
    for (payload,) in db.execute('SELECT payload_json FROM incoming_updates'):
        update = json.loads(payload)
        m = update.get('message') or {}
        if (m.get('from') or {}).get('id') == human and (m.get('chat') or {}).get('id') == chat:
            theirs[m.get('message_id')] = said(update, m.get('message_thread_id'))
    sent = db.execute('SELECT message_id, thread_id, text FROM handoff_messages WHERE chat_id = ?', (chat,))
    return theirs, {n: Said(topic or 1, text or '', True, None) for n, topic, text in sent}


def core_texts(path, human, chat):
    """The same, as the database of a conversation of the new core keeps it."""
    theirs, ours, parts = {}, {}, {}
    with contextlib.closing(sqlite3.connect(f'{pathlib.Path(path).resolve().as_uri()}?mode=ro', uri=True, timeout=5)) as db:
        for kind, body in db.execute("SELECT kind, body FROM docs WHERE kind IN ('original', 'delivery')"):
            doc = json.loads(body)
            if kind == 'original':
                if doc['surface'] != 'telegram' or doc['author'] != {'kind': 'human', 'id': str(human)}:
                    continue
                to, message, out = doc['return_address'], doc['return_address'].get('message'), theirs
            else:
                to, message, out = doc['destination'], doc['state'].get('message'), ours
            at, _, topic = to['conversation'].partition(':')
            if to['surface'] != 'telegram' or at != str(chat) or not str(message).isdecimal():
                continue
            topic = int(topic or 1)
            if kind == 'original':
                raw = (doc.get('envelope') or {}).get('raw')
                out[int(message)] = said(raw if isinstance(raw, dict) else {}, topic)._replace(text=doc['text'])
            else:
                parts.setdefault(int(message), []).append((doc.get('created_at') or 0, doc.get('part') or 0, doc['text']))
                out[int(message)] = Said(topic or 1, '', True, None)
    # One message may hold several texts (the progress of a turn): all count.
    return theirs, {n: m._replace(text='\n'.join(t for *_, t in sorted(parts[n]))) for n, m in ours.items()}


def numbered(line, bare=False):
    """(number, text) of a line that begins with one, or None. With `bare`, a
    space after the number is a mark too, as a person writes it."""
    mark = r'\s*([0-9]+)(?:\s*[.):-](?![0-9])\s*' + (r'|\s+|$' if bare else '') + ')(.*)'
    m = re.match(mark, line)
    return m and (m[1], m[2].strip())


def item(text, number):
    """The item of this number in a question, with the lines under it. None if
    it has none, more than one or an empty one."""
    found, here = [], False
    for line in text.splitlines():
        if m := numbered(line):
            here = m[0] == str(number)
            if here:
                found.append([m[1]])
        elif here and line.strip():
            found[-1].append(line.strip())
    return ' '.join(found[0]).strip() or None if len(found) == 1 and found[0][0] else None


# The question's first line says that each number decides one row, so that the
# person consents to the form too.
FORM = re.compile(r'\b(each number decides (only )?one|cada número decide (una sola|un solo|una|un))\b', re.IGNORECASE)


def first_line(text):
    return next((line.strip() for line in unicodedata.normalize('NFC', text).splitlines() if line.strip()), '')


def answered(answer, message, ours):
    """The question a numbered answer is to, which whoever cites it does not
    choose: the message it replies to, or else the last one with numbers that
    the daimon sent before it in its conversation. None if there is none."""
    here = {n for n, m in ours.items() if m.topic == message.topic}
    if message.replied is OTHER:
        return None
    if message.replied:
        to, words = message.replied
        # A topic's first message is before all that was sent in it.
        if words or to in ours or not here or to > min(here):
            return to
    # A chat's messages are numbered in the order they were sent.
    return max((n for n in here if n < answer and any(map(numbered, ours[n].text.splitlines()))), default=None)


def replies(text, question):
    """{number: answer} of a numbered message. The question pasted back is not
    an answer. What is outside its numbered lines, or a number that is there
    twice, may change what the others say: then none of it is an answer."""
    plain = lambda line: ' '.join(line.split())  # noqa: E731
    pasted, out = {plain(line) for line in question.splitlines()}, {}
    for line in text.splitlines():
        if not line.strip() or plain(line) in pasted:
            continue
        if not (m := numbered(line, bare=True)):
            raise ValueError('has text outside its numbered lines')
        if m[0] in out:
            raise ValueError(f'has the number {m[0]} twice')
        asked = item(question, m[0])
        out[m[0]] = plain(m[1]).removeprefix(asked).strip() if asked else plain(m[1])
    return out


def words(given, db, human, chat, answers=()):
    """({row: citation}, {row: its question and answer}), each a message the
    person wrote, or the numbered answer to a question that names the row:
    what a number means was fixed before it was answered."""
    out, told = {}, {}
    for word in given:
        row, _, cited = word.partition('=')
        if not re.fullmatch('[1-9][0-9]*(/[1-9][0-9]*#[1-9][0-9]*)?', cited) or row in out:
            raise ValueError(f'--word {word}: want ROW=MESSAGE_ID or ROW=QUESTION_ID/ANSWER_ID#N, one per row, the numbers as Telegram gives them')
        if v1_acceptance.spent(v1_acceptance.citation(f'telegram:{cited}'), map(v1_acceptance.citation, out.values())):
            raise ValueError(f'--word {word}: that message, or that number of it, already lets go of another row')
        out[row] = f'telegram:{cited}'
    if not out:
        return out, told
    theirs, ours = old_texts(db, human, chat)
    for path in answers:
        wrote, sent = core_texts(path, human, chat)
        theirs, ours = theirs | wrote, ours | sent
    for row, citation in out.items():
        question, _, answer = citation.removeprefix('telegram:').rpartition('/')
        answer, _, number = answer.partition('#')
        message = theirs.get(int(answer))
        if not message:
            raise ValueError(f'--word {row}: message {answer} is not one the person wrote here')
        if not message.own:
            raise ValueError(f'--word {row}: message {answer} is not marked as written by the person: it is a forward, or older than that mark')
        if not number:
            continue
        if int(question) not in ours or int(question) >= int(answer):
            raise ValueError(f'--word {row}: message {question} is not one the daimon sent here before {answer}')
        if (to := answered(int(answer), message, ours)) != int(question):
            raise ValueError(f'--word {row}: message {answer} answers {to or "another message"}, not {question}')
        text = ours[int(question)].text
        if not FORM.search(first_line(text)):
            raise ValueError(f'--word {row}: the first line of the question {question} does not say that each number decides one row')
        asked = item(text, number)
        if not asked or not asked.endswith(f'({row})'):
            raise ValueError(f'--word {row}: the item {number} of the question {question} is not one that ends with ({row})')
        try:
            reply = replies(message.text, text).get(number)
        except ValueError as e:
            raise ValueError(f'--word {row}: message {answer} {e}: ask the person again') from e
        if not reply:
            raise ValueError(f'--word {row}: message {answer} has no item {number} with an answer')
        told[row] = {'form': first_line(text), 'question': f'{number}. {asked}', 'answer': f'{number}. {reply}', 'message': message.text}
    return out, told


def make(key, entry, store, gateway, wanted, record, given=(), now=None, replaces=None, sessions=(), consoles=CONSOLES, answers=(), own=False,
         given_to=None, new_topics=None, mcp_logs=(), goes_on=None):
    # It says what is not asked for only where the entry runs on it: not known here, or another one than the entry's, all are.
    own_harness = entry['conversation'].get('harness')
    goes_on = goes_on if goes_on in FAMILIES and FAMILIES[goes_on] == FAMILIES.get(own_harness) else None
    declared = [s.get('name', '') for s in listed_servers(entry)]
    entry = {**entry, 'given': listed(entry)}
    if entry['conversation']['id'] != key:
        raise ValueError(f'the entry configuration serves {entry["conversation"]["id"]}, not {key}')
    if not re.fullmatch(r'-?[1-9][0-9]*:(0|[1-9][0-9]*)', key):
        raise ValueError(f'{key} is not how a topic is written: CHAT:THREAD, no sign but a minus, no leading zero')
    if not re.fullmatch(r'[0-9a-f]{40}', wanted['commit']):
        raise ValueError(f'this binary is of {wanted["commit"]}, no commit: build the release from a clean checkout')
    if record['commit'] != wanted['commit'] or record['catalogue_sha256'] != wanted['catalogue_sha256']:
        raise ValueError(f'the acceptance run is of {record["commit"]}, and this release is {wanted["commit"]}, or their catalogs differ')
    # A topic that takes over another keeps what it uses itself: both count.
    measured = [tuple(map(int, k.split(':'))) for k in dict.fromkeys((key, replaces or key))]
    chat, topic = measured[0]
    human = int(entry['human'])
    terms = {part for r in wanted['rows'] for u in r['used'] for part in u.split('+')} - {'always', 'none'}
    terms |= {f'surface:{s}' for r in wanted['rows'] for s in r['surfaces'] if s not in ('telegram', 'daimon', 'owner')}
    # A topic uses a server that the old engine gives it, not one it never had.
    servers = {t for t in terms if t.startswith('mcp:')}
    with contextlib.closing(open_store(store)) as db:
        found = [evidence(db, terms - servers, entry if place == measured[0] else None, human, *place) for place in measured]
        # Declared for a topic, or used by its session: it must have it. The rest
        # a session was offered (its account's connectors, a plugin's) is only named.
        had, seen_there, refused, from_logs, unread, gave, unknown = set(), {}, {}, {}, set(), set(), set()
        # What a session of Claude used is asked for where its next turn runs there. Of the Home publisher it says whether it ever had one, in any harness.
        in_claude, once = FAMILIES.get(goes_on, 'claude') == 'claude', set()
        # Only its own transcript tells what a Claude session used beyond its
        # configuration: one not read may have used any server.
        for place in measured:
            for kept, new in zip((gave, unknown), old_publisher(db, gateway, consoles, *place), strict=True):
                kept |= set(new)
            had |= old_servers(db, gateway, consoles, *place, goes_on if place == measured[0] else None, own_harness)
            for harness, what in not_read(db, sessions, *place):
                session = what.removeprefix('the claude session ')
                logged = logged_servers(db, session, *place, {*declared, *RENAMED, *FIELDS.values()}, mcp_logs) if session != what else None
                if logged is None:
                    unread.add((harness, what))
                    if harness == 'claude':
                        (had if in_claude or place != measured[0] else once).add(f'{UNKNOWN}{what}, not given with --session')
                else:
                    from_logs[session] = sorted(logged)
                    (had if in_claude or place != measured[0] else once).update(logged)
        signs, own_tools = {}, {}
        for path in sessions:
            for total, new in zip((seen_there, refused, signs, own_tools), session_servers(path), strict=True):
                for n, calls in new.items():
                    total[n] = total.get(n, 0) + calls
        for n, calls in signs.items():  # with a tool of its own in any of its sessions, such a call is one more of them
            to = seen_there if own_tools.get(n) else refused
            to[n] = to.get(n, 0) + calls
        # A transcript does not say of which of the two topics it is: with another one that it takes over, all count.
        (had if in_claude or len(measured) > 1 else once).update(n for n, calls in seen_there.items() if calls and n != 'daimon')
        missing = lost(had, listed(entry), recalls(entry))
        before = left_before(db, gateway, consoles, chat, topic, goes_on, {**{n: None for n in once if not n.startswith(UNKNOWN)}, **{n: calls for n, calls in seen_there.items() if calls}}) if goes_on else {}
        before = {n: before[n] for n in lost(before.keys() - had, listed(entry), recalls(entry))}
        # The echo of the deploys had no server, and needs no list.
        config = tomllib.loads(pathlib.Path(gateway).read_text())
        echo = all(only_echo(db, config, *place) for place in measured)
        gave |= {f'its server {n}' for n in had | once if publishes(n) and not n.startswith(UNKNOWN)}
        unknown |= {n.removeprefix(UNKNOWN) for n in had | once if n.startswith(UNKNOWN)}
        publisher = 'had' if gave else 'unknown' if unknown else 'never'
        # In the words of the row (tg-topic-conversation): asked of a topic that is born, and of one
        # that has created topics; a count that cannot be read is not 0. One that only moves has its
        # entry before it is given to the new core, by whoever moves it.
        if not isinstance((new_topics or {}).get('on'), bool):
            raise ValueError('the flag store of the entry does not say whether new topics open by themselves')
        born, created = given_to in ('birth', 'common'), topics_created(db, human, measured)
        door = {**new_topics, 'asked': born or created['count'] != 0, 'born': born, 'topics_created': created}
        let_go, told = words(given, db, human, chat, answers)
        found.append({t: sum(t[4:] in n or n.startswith(UNKNOWN) for n in had) for t in servers})
        return {
            'schema': wanted['schema'], 'conversation': key, 'commit': wanted['commit'],
            'catalogue_sha256': wanted['catalogue_sha256'], 'accepted_commit': record['commit'],
            'made_at': int(time.time() * 1000) if now is None else now,
            'measured': [f'{c}:{t}' for c, t in measured], 'evidence': {t: max(f.get(t, 0) for f in found) for t in sorted(terms)},
            'settings': {s: is_set(s, entry, db, human, chat, topic, missing, publisher, door, gateway, echo, given_to == 'common')
                         for s in sorted({s for r in wanted['rows'] for s in r['settings']})},
            'own': bool(own or let_go or replaces),
            'words': let_go,
            'answers': told,
            # Whether the old engine ever gave it a Home publisher, by its configuration as it is now.
            'home_publisher': {'old_engine': publisher, 'by': sorted(gave), 'not_read': sorted(unknown),
                               'entry': any(map(publishes, listed(entry)))},
            # The switch of a topic that opens by itself, as this host has it now, and whether this one uses it.
            'new_topic_door': door,
            'mcp_servers': {'echo': echo, 'old': sorted(had), 'new': sorted(listed(entry)), 'lost': missing,
                            # Its list has them, they carry the memory, and its adapter does not say that it would give them.
                            'not_confirmed': sorted({s.get('name', '') for s in listed_servers(entry) if carries_memory(s)} - set(listed(entry))),
                            # Where its next turn runs, if whoever asks knows it, and what it had in another harness and has not there today: this move does not take it.
                            'next_harness': goes_on and FAMILIES[goes_on], 'left_before': before,
                            'sessions_not_read': sorted(what for _, what in unread),
                            # Its transcript is not here: what Claude's own logs of its servers name for it, called or not.
                            'from_mcp_logs': from_logs,
                            'offered_unused': lost({n for n, calls in seen_there.items() if not calls} - had - set(refused), listed(entry)),
                            # It called these, and no call ever got past a sign-in: no capability it had.
                            'never_signed_in': {n: calls for n, calls in sorted(refused.items()) if n not in had}},
            # Asked of it only if it is one now; who consulted it before is told, and asks nothing.
            'arbiter': {'now': is_arbiter(gateway, chat, topic), 'consulted': db.execute(
                'SELECT count(*) FROM arbiter_consultations WHERE arbiter_chat = ? AND arbiter_topic = ?', (chat, topic)).fetchone()[0]},
        }


def flag(binary, *args, store=None):
    """What the binary says of `args`: (exit, document). Without `store`, of `acceptance` and them."""
    # An earlier release takes the word `acceptance` for a store's path.
    with tempfile.TemporaryDirectory() as d:
        r = subprocess.run([str(pathlib.Path(binary).resolve()), store or 'acceptance', *map(str, args)], cwd=d,
                           capture_output=True, text=True, timeout=60)
    try:
        if not r.stdout.startswith('{"') or not args and r.returncode:
            raise ValueError
        return r.returncode, json.loads(r.stdout)
    except ValueError:
        raise ValueError(f'{binary} has no acceptance gate: it is of an earlier release') from None


def judge(binary, key, report, store=None, given_to=None):
    """The binary's judgement of a report, and what it is given to: `birth`, `common` or a handover."""
    if not given_to:
        return flag(binary, key, report)
    return flag(binary, *((given_to, key) if given_to in ('birth', 'common') else ('accepted', given_to)), report, store=store)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('key')
    for name in ('--entry', '--flag', '--store', '--gateway', '--out'):
        p.add_argument(name, required=True)
    p.add_argument('--for', dest='given_to', metavar='WHAT', help='what is judged with it, in the flag store of the entry: `birth`, a topic born on the new core whose'
                   ' entry starts for the first time; `common`, the class of a topic that a person opens; or the id of a handover in progress')
    p.add_argument('--own', action='store_true', help="the topic's own report: it does not speak for its class")
    p.add_argument('--replaces', metavar='KEY', help='the conversation a fresh topic takes over: its use counts too')
    p.add_argument('--word', action='append', default=[], metavar='ROW=MESSAGE_ID',
                   help='a message the person wrote for that row, or ROW=QUESTION_ID/ANSWER_ID#N: the item N of their answer'
                        ' to the item N, ending in (ROW), of a message the daimon sent before')
    p.add_argument('--answers', action='append', default=[], metavar='CORE_SQLITE',
                   help='the database of a conversation of the new core where those messages are (its DIR/core.sqlite)')
    p.add_argument('--session', action='extend', nargs='+', default=[], metavar='TRANSCRIPT',
                   help="the native Claude sessions of the topic, all of them, each with its copy in every account: a server"
                        " that one used counts too. With one not given, mcp_servers is not set")
    p.add_argument('--mcp-logs', action='append', default=[], metavar='DIR',
                   help="a copy of Claude's own logs of its MCP servers (%s), made before it deleted some, with the time of each file: read"
                        ' with those of now for a session whose transcript is not here' % MCP_LOGS)
    p.add_argument('--next', dest='goes_on', metavar='HARNESS',
                   help='where the Gateway says that its next turn runs (`daimon-gateway continuity next`): only the servers of that harness are asked for,'
                        ' and what it had in another one is named. Without it, or with one not known here, all are asked for')
    p.add_argument('--consoles', default=CONSOLES, help="the old engine's selection of consoles (%(default)s)")
    p.add_argument('--record', help='the acceptance record, when it is already here (else the one its release carries, or fetched with gh)')
    a = p.parse_args()
    a.record = a.record or (RECORD if RECORD.is_file() else None)
    if a.consoles != CONSOLES and not pathlib.Path(a.consoles).is_file():
        sys.exit(f'no report: there is no {a.consoles}')  # named and not there: which console a topic has would be taken for none
    try:
        _, wanted = flag(a.flag)
        v1_acceptance.stamped(pathlib.Path(a.flag).parent, wanted['commit'])
        record = v1_acceptance.read_record(a.record, wanted['commit']) if a.record else v1_acceptance.release(wanted['commit'])
        entry = read_entry(a.entry)
        report = make(a.key, entry, a.store, a.gateway, wanted, record, a.word,
                      replaces=a.replaces, sessions=a.session, consoles=a.consoles, answers=a.answers, own=a.own, mcp_logs=a.mcp_logs, goes_on=a.goes_on,
                      given_to=a.given_to, new_topics=flag(a.flag, 'new-topics', store=entry['flag_store'])[1])
        if not any(n for e, n in report['evidence'].items() if not e.startswith(('command:', 'harness:', 'surface:'))):
            print(f'{" and ".join(report["measured"])}: no use in the store. If it takes over another conversation, name that one with --replaces', file=sys.stderr)
        servers = report['mcp_servers']
        unknown = [n for n in servers['lost'] if n.startswith(UNKNOWN)]
        if lacks := [n for n in servers['lost'] if n not in unknown]:
            print(f'{a.key} loses MCP servers that the old engine gives it: {", ".join(lacks)}. Add them to'
                  " the entry's adapter.mcp_servers, or the person lets go of mcp-per-topic", file=sys.stderr)
        if servers['not_confirmed']:
            print(f'{a.key}: its list has {", ".join(servers["not_confirmed"])}, and its adapter does not confirm that it would start with it: it does not count', file=sys.stderr)
        for line in left_words(a.key, servers):
            print(line, file=sys.stderr)
        if unknown:
            print(f'{a.key} may lose MCP servers this cannot read, so mcp_servers is not set: {"; ".join(unknown)}', file=sys.stderr)
        door = report['new_topic_door']
        print(f'{a.key}: topics created from it: {json.dumps(door["topics_created"])}. New topics open by themselves here: {door["on"]};'
              f' {"asked" if door["asked"] else "not asked"} of it', file=sys.stderr)
        if not report['settings'].get('new_topic_door', True):
            print(f'{a.key} is born, or may have created topics, and they do not open by themselves on this host: {json.dumps(door)}', file=sys.stderr)
        if (publisher := report['home_publisher'])['old_engine'] != 'never' and not publisher['entry']:
            print(f'{a.key} had a Home publisher in the old engine ({"; ".join(publisher["by"])}) and its entry has none' if publisher['by'] else
                  f'{a.key}: whether it had a Home publisher is not known, so mcp:home is not set: {"; ".join(publisher["not_read"])}', file=sys.stderr)
        if other := [w for w in servers['sessions_not_read'] if not w.startswith(('the claude', 'a claude'))]:
            print(f'not read, of another harness (its servers are not compared): {", ".join(other)}', file=sys.stderr)
        if servers['offered_unused']:
            print(f'its session was also offered, and never used: {", ".join(servers["offered_unused"])}', file=sys.stderr)
        for session, names in servers['from_mcp_logs'].items():
            print(f'the claude session {session} has no transcript here: its servers are read from the MCP logs: {", ".join(names)}', file=sys.stderr)
        if servers['never_signed_in']:
            print(f'it called these, and every call was, or failed at, a sign-in that was never made, so they are not asked of it: {json.dumps(servers["never_signed_in"])}', file=sys.stderr)
        if (arbiter := report['arbiter'])['consulted'] and not arbiter['now']:
            print(f'it was consulted as an arbiter {arbiter["consulted"]} times, and the old engine no longer has it as one: it is not asked to be', file=sys.stderr)
        for row, pair in report['answers'].items():
            print(f'{row}\n  {pair["form"]}\n  {pair["question"]}\n  {pair["answer"]}', file=sys.stderr)
        for whole in dict.fromkeys(pair['message'] for pair in report['answers'].values()):
            print('the whole answer:\n' + textwrap.indent(whole, '  '), file=sys.stderr)
        out = pathlib.Path(a.out)
        out.touch(0o600)
        if report['answers']:
            out.chmod(0o600)  # It holds the person's answers.
        out.write_text(json.dumps(report, indent=1) + '\n')
        code, verdict = judge(a.flag, a.key, pathlib.Path(a.out).resolve(), entry['flag_store'] if a.given_to else None, a.given_to)
    except (ValueError, KeyError, OSError, sqlite3.Error, subprocess.SubprocessError) as e:
        sys.exit(f'no report: {e}')
    if code:
        sys.exit(verdict['error'])
    print(json.dumps(verdict, indent=1))


if __name__ == '__main__':
    main()
