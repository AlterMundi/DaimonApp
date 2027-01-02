#!/usr/bin/env python3
"""The acceptance report of a topic for one release, from which
`daimon-engine-flag` judges whether its entry may start for the first time.

This script only gathers what the binary cannot know, read only:

- use: how often each evidence named in the catalog's `used` cells is found in
  the Gateway's store, for this topic, and for the person's commands and app,
  in any topic (what a person does elsewhere is what they will do here).
  Counts only: no text of a message is read out, printed or kept;
- the entry's configuration, for the `set` cells;
- whether a topic opens by itself on this host now (`new_topic_door`): what the
  running Gateway and the opener say in the entry's flag store;
- that the release's commit passed its whole acceptance run on master.

`--for birth` is the report of a topic that was born on the new core and has no
entry yet. A row not shown does not refuse it; anything else does, and so does
the Gateway's store with turns of it. `--for common` is the class of a topic
that a person opens now (KEY is one that does not exist).

The binary decides, with the catalog it was built from; this prints its
decision, which says which rows are missing.

  python3 -B scripts/topic_acceptance.py KEY --for birth|common --entry entry.json \\
      --flag PKG/bin/daimon-engine-flag --store STORE.sqlite3 \\
      --gateway GATEWAY.toml --out REPORT.json [--record v1-acceptance-record.json]
"""
import argparse
import collections
import contextlib
import json
import pathlib
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
import tomllib

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance  # noqa: E402

# A release carries its own, with the files of scripts/topic/release-files.txt: there is no repository there to ask.
RECORD = v1_acceptance.ROOT / 'v1-acceptance-record.json'

MEDIA = ('photo', 'document', 'video', 'audio', 'animation', 'video_note', 'sticker')
# What each evidence counts, `:chat`, `:topic` and `:human` bound. `S` is the
# topic's sessions. An evidence that needs the messages themselves is in seen().
S = '(SELECT id FROM sessions WHERE chat_id = :chat AND thread_id = :topic)'
# The person's app, in any topic: that it was only read leaves no trace. What
# they typed in the general, and their commands, are in the flag store (typed()).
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
COMMANDS = v1_acceptance.ROOT / 'crates/daimon-entry/src/ingress.rs'
KINDS = ('kind:media', 'kind:forward', 'kind:voice', 'kind:quote')
HARNESSES = ('harness:claude', 'harness:codex', 'harness:antigravity', 'harness:muse')
# The harness of each name an entry or the Gateway's store gives one.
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
    """{name: the names of the same command}, from the entry's own table: the
    arms of `command` (`("/effort" | "/think", args) => ...`)."""
    source = COMMANDS.read_text() if source is None else source
    body = re.search(r'^fn command\(.*?^}', source, re.M | re.S)
    out = {}
    for new, arm in re.findall(r'^ {8}\((new @ \()?("/[^,\n]*?)\)?, [^\n]*=> ', body[0], re.M) if body else []:
        names = {n.lower() for n in re.findall(r'"/([^"]+)"', arm)}
        for n in names:
            out[n] = frozenset({n}) if new else names  # `new @` tells its names apart
    if len(out) < 12:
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


def typed(flag_store, human):
    """What the person typed in the app that the Gateway gave to the new core,
    of which its own store keeps nothing: how much, and its commands."""
    n, same = collections.Counter(), aliases()
    with contextlib.closing(open_store(flag_store)) as db:
        for raw in db.execute("SELECT payload FROM journal WHERE entry = 'web' UNION ALL SELECT payload FROM commands WHERE entry = 'web'"):
            said = json.loads(raw[0]) or {}
            if said.get('author') != human or (said.get('client') or {}).get('surface') == 'deploy-canary':
                continue
            n.update(('surface:web', 'surface:miniapp'))
            if command := command_of(said.get('command') or said.get('text') or ''):
                n.update(f'command:{name}' for name in same.get(command, {command}))
    return n


def recorded(db, chat, topic):
    """The harnesses the Gateway recorded for a topic: chosen for it, or the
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
    """The `harness:` evidence of one topic: what the Gateway recorded, and
    what its entry serves. One this cannot tell, or has
    no family for, may be any: all count."""
    names = recorded(db, chat, topic)
    names |= {entry['conversation'].get('harness'), *entry.get('adapters', {})}
    if not names or names - set(FAMILIES):
        return set(HARNESSES)
    return {f'harness:{FAMILIES[n]}' for n in names}


def evidence(db, terms, entry, human, chat, topic):
    found = collections.Counter(seen(db, human, chat, topic)) + typed(entry['flag_store'], human)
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
    path = entry['adapter'].get('mcp_servers')
    if not path or not pathlib.Path(path).is_file():
        return []
    servers = json.loads(pathlib.Path(path).read_text()).get('servers', [])
    if not isinstance(servers, list):
        return list(servers)
    family = FAMILIES.get(entry['conversation'].get('harness'))
    return [s.get('name', '') for s in servers if (not family or family in s.get('harnesses', [family])) and opted_in(s, entry)]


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


def is_set(name, entry, db, human, chat, topic, door, gateway, common=False):
    if name.startswith('gateway.'):
        # Of the Gateway, not of the entry: in its `[interaction]`, or for one of its bodies.
        config = tomllib.loads(pathlib.Path(gateway).read_text()).get('interaction') or {}
        return any(t.get(name[8:]) for t in (config, *config.values()) if isinstance(t, dict))
    if name == 'mcp_servers':
        return bool(listed(entry))
    if name == 'new_topic_door':
        return door
    if name in ('mcp:home', 'arbiter'):
        return True  # One that is born never had either, and loses nothing.
    if name.startswith('mcp:'):
        return any(name[4:] in n for n in listed(entry))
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


def make(key, entry, store, gateway, wanted, record, given_to, new_topics, now=None):
    if entry['conversation']['id'] != key:
        raise ValueError(f'the entry configuration serves {entry["conversation"]["id"]}, not {key}')
    if not re.fullmatch(r'-?[1-9][0-9]*:(0|[1-9][0-9]*)', key):
        raise ValueError(f'{key} is not how a topic is written: CHAT:THREAD, no sign but a minus, no leading zero')
    if not re.fullmatch(r'[0-9a-f]{40}', wanted['commit']):
        raise ValueError(f'this binary is of {wanted["commit"]}, no commit: build the release from a clean checkout')
    if record['commit'] != wanted['commit'] or record['catalogue_sha256'] != wanted['catalogue_sha256']:
        raise ValueError(f'the acceptance run is of {record["commit"]}, and this release is {wanted["commit"]}, or their catalogs differ')
    if not isinstance((new_topics or {}).get('on'), bool):
        raise ValueError('the flag store of the entry does not say whether new topics open by themselves')
    chat, topic = map(int, key.split(':'))
    human = int(entry['human'])
    terms = {part for r in wanted['rows'] for u in r['used'] for part in u.split('+')} - {'always', 'none'}
    terms |= {f'surface:{s}' for r in wanted['rows'] for s in r['surfaces'] if s not in ('telegram', 'daimon', 'owner')}
    with contextlib.closing(open_store(store)) as db:
        return {
            'schema': wanted['schema'], 'conversation': key, 'commit': wanted['commit'],
            'catalogue_sha256': wanted['catalogue_sha256'], 'accepted_commit': record['commit'],
            'made_at': int(time.time() * 1000) if now is None else now,
            'evidence': evidence(db, terms, entry, human, chat, topic),
            'settings': {s: is_set(s, entry, db, human, chat, topic, new_topics['on'], gateway, given_to == 'common')
                         for s in sorted({s for r in wanted['rows'] for s in r['settings']})},
            'new_topic_door': new_topics, 'mcp_servers': sorted(listed(entry)),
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


def judge(binary, key, report, store, given_to):
    """The binary's judgement of a report, for what it is given to."""
    return flag(binary, given_to, key, report, store=store)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('key')
    for name in ('--entry', '--flag', '--store', '--gateway', '--out'):
        p.add_argument(name, required=True)
    p.add_argument('--for', dest='given_to', choices=('birth', 'common'), required=True, help='what is judged with it, in the flag store of the entry: `birth`, a topic'
                   ' whose entry starts for the first time; or `common`, the class of a topic that a person opens')
    p.add_argument('--record', help='the acceptance record, when it is already here (else the one its release carries, or fetched with gh)')
    a = p.parse_args()
    a.record = a.record or (RECORD if RECORD.is_file() else None)
    try:
        _, wanted = flag(a.flag)
        v1_acceptance.stamped(pathlib.Path(a.flag).parent, wanted['commit'])
        record = v1_acceptance.read_record(a.record, wanted['commit']) if a.record else v1_acceptance.release(wanted['commit'])
        entry = read_entry(a.entry)
        report = make(a.key, entry, a.store, a.gateway, wanted, record, a.given_to, flag(a.flag, 'new-topics', store=entry['flag_store'])[1])
        if not report['settings'].get('new_topic_door', True):
            print(f'{a.key} is born, and new topics do not open by themselves on this host: {json.dumps(report["new_topic_door"])}', file=sys.stderr)
        out = pathlib.Path(a.out)
        out.touch(0o600)
        out.write_text(json.dumps(report, indent=1) + '\n')
        code, verdict = judge(a.flag, a.key, out.resolve(), entry['flag_store'], a.given_to)
    except (ValueError, KeyError, OSError, sqlite3.Error, subprocess.SubprocessError) as e:
        sys.exit(f'no report: {e}')
    if code:
        sys.exit(verdict['error'])
    print(json.dumps(verdict, indent=1))


if __name__ == '__main__':
    main()
