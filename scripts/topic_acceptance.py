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
- that the release's commit passed its whole acceptance run on master;
- the person's words: `--word ROW=MESSAGE_ID`, one message for one row. The
  message has to be in the store and written by the entry's human.

The binary decides, with the catalog it was built from; this prints its
decision, which says which rows are missing and how to clear each.

  python3 -B scripts/topic_acceptance.py KEY --entry entry.json \\
      --flag PKG/bin/daimon-engine-flag --store OLD_STORE.sqlite3 --out REPORT.json \\
      [--replaces OLD_KEY] [--word ROW=MESSAGE_ID ...] [--record v1-acceptance-record.json]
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

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import v1_acceptance  # noqa: E402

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
                      f' + (SELECT count(*) FROM conversation_matrix_publications WHERE entry_session IN {S})',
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
    'arbiter': 'SELECT count(*) FROM arbiter_consultations WHERE caller_chat = :chat AND caller_topic = :topic',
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
    return term in ('always', 'none') or term in MEASURES or term in KINDS or term in HARNESSES \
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


def harnesses(db, entry, chat, topic):
    """The `harness:` evidence of one topic: what the old engine recorded for it
    and ran its last turn with, and for the entry's own (`entry`) what it serves.
    One this cannot tell, or has no family for, may be any: all count."""
    at = {'chat': chat, 'topic': topic}
    names = {h for (h,) in db.execute(f'SELECT harness FROM new_topic_harness WHERE session_id IN {S}'
                                      f' UNION SELECT execution_harness FROM turns WHERE id = (SELECT max(id) FROM turns WHERE session_id IN {S})', at)}
    # The harness chosen when the topic was created (`empty_profile`).
    for (profile,) in db.execute("SELECT json_extract(doc, '$.context.empty_profile') FROM interaction_creations"
                                 ' WHERE entry_chat = :chat AND topic = :topic', at):
        if profile:
            names.add(json.loads(profile).get('harness', 'codex'))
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


def is_set(name, entry, db, human, chat, topic):
    servers = entry['adapter'].get('mcp_servers')
    if name == 'mcp_servers' or name.startswith('mcp:'):
        if not servers or not pathlib.Path(servers).is_file():
            return False
        listed = json.loads(pathlib.Path(servers).read_text()).get('servers', [])
        names = [s.get('name', '') for s in listed] if isinstance(listed, list) else list(listed)
        return bool(names) if name == 'mcp_servers' else any(name[4:] in n for n in names)
    value = entry
    for part in name.split('.'):
        value = value.get(part) if isinstance(value, dict) else None
    if name == 'app_stream' and value:
        # The app reads the topic through its session of the paired human.
        return bool(db.execute('SELECT count(*) FROM sessions WHERE chat_id = ? AND thread_id = ? AND creator_user_id = ?',
                               (chat, topic, human)).fetchone()[0])
    return bool(value)


def words(given, db, human, chat):
    """{row: citation}, each a message the person wrote."""
    out = {}
    for item in given:
        row, _, message = item.partition('=')
        if not re.fullmatch('[1-9][0-9]*', message) or row in out:
            raise ValueError(f'--word {item}: want ROW=MESSAGE_ID, one per row, the number as Telegram gives it')
        if f'telegram:{message}' in out.values():
            raise ValueError(f'--word {item}: that message already lets go of another row')
        out[row] = f'telegram:{message}'
    if out:
        written = {m.get('message_id') for _, m, _ in messages(db, human, chat)}
        for row, citation in out.items():
            if int(citation.split(':')[1]) not in written:
                raise ValueError(f'--word {row}: message {citation.split(":")[1]} is not one the person wrote here')
    return out


def make(key, entry, store, wanted, record, given=(), now=None, replaces=None):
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
    with contextlib.closing(open_store(store)) as db:
        found = [evidence(db, terms, entry if place == measured[0] else None, human, *place) for place in measured]
        return {
            'schema': wanted['schema'], 'conversation': key, 'commit': wanted['commit'],
            'catalogue_sha256': wanted['catalogue_sha256'], 'accepted_commit': record['commit'],
            'made_at': int(time.time() * 1000) if now is None else now,
            'measured': [f'{c}:{t}' for c, t in measured], 'evidence': {t: max(f[t] for f in found) for t in sorted(terms)},
            'settings': {s: is_set(s, entry, db, human, chat, topic)
                         for s in sorted({s for r in wanted['rows'] for s in r['settings']})},
            'words': words(given, db, human, chat),
        }


def flag(binary, *args):
    # An earlier release takes the word `acceptance` for a store's path.
    with tempfile.TemporaryDirectory() as d:
        r = subprocess.run([str(pathlib.Path(binary).resolve()), 'acceptance', *map(str, args)], cwd=d,
                           capture_output=True, text=True, timeout=60)
    try:
        if not r.stdout.startswith('{"') or not args and r.returncode:
            raise ValueError
        return r.returncode, json.loads(r.stdout)
    except ValueError:
        raise ValueError(f'{binary} has no acceptance gate: it is of an earlier release') from None


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('key')
    for name in ('--entry', '--flag', '--store', '--out'):
        p.add_argument(name, required=True)
    p.add_argument('--replaces', metavar='KEY', help='the conversation a fresh topic takes over: its use counts too')
    p.add_argument('--word', action='append', default=[], metavar='ROW=MESSAGE_ID')
    p.add_argument('--record', help='the acceptance record, when it is already here (else fetched with gh)')
    a = p.parse_args()
    try:
        _, wanted = flag(a.flag)
        v1_acceptance.stamped(pathlib.Path(a.flag).parent, wanted['commit'])
        record = v1_acceptance.read_record(a.record, wanted['commit']) if a.record else v1_acceptance.release(wanted['commit'])
        report = make(a.key, json.loads(pathlib.Path(a.entry).read_text()), a.store, wanted, record, a.word, replaces=a.replaces)
        if not any(n for e, n in report['evidence'].items() if not e.startswith(('command:', 'harness:', 'surface:'))):
            print(f'{" and ".join(report["measured"])}: no use in the store. If it takes over another conversation, name that one with --replaces', file=sys.stderr)
        pathlib.Path(a.out).write_text(json.dumps(report, indent=1) + '\n')
        code, verdict = flag(a.flag, a.key, pathlib.Path(a.out).resolve())
    except (ValueError, KeyError, OSError, sqlite3.Error, subprocess.SubprocessError) as e:
        sys.exit(f'no report: {e}')
    if code:
        sys.exit(verdict['error'])
    print(json.dumps(verdict, indent=1))


if __name__ == '__main__':
    main()
