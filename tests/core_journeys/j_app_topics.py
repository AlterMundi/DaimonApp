#!/usr/bin/env python3
"""The Topics of a being with no Telegram open by themselves: the real
Gateway with Telegram off, the real dashboard, scripts/topic/open_topic.py
and deploy-topic.sh as on a host (j_topic_open.py says what is not real there), and
the production entry with `app_home`. No relay is made, and a fake Bot API has to
be asked nothing.

T1. the person asks for a Topic in the app: it is created, opens by itself, and
    answers them there, once.
T2. that Topic, where nothing ever ran in this Gateway: `/status` chosen and by
    name is answered in the app, a commission of the general is done there, and
    a deploy's canary for it enters and is read.
T3. its release cannot serve a being with no Telegram: a Topic that the person
    asked for does not open, they are told so once, in the app, and what they
    wrote to it waits; repaired, it opens and answers.
T4. they ask for a Topic before the opener ran for the first time: the app lists
    it from its birth, and once the opener runs it opens and answers.
T7. a Topic where nobody answers any more (`goes_on`): what the person sends it
    from the app is answered there with that, once for each message, and is kept;
    nobody is woken.
T8. whoever opens the Topics stops, and the person writes from the app to one
    that was closed: they are told there, once, that it could not be opened yet,
    and are answered when that works again.

usage: j_app_topics.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> [T1 ...]
"""
import contextlib
import json
import pathlib
import sqlite3
import sys
import tempfile
import time
import types
import uuid

from j_app_only import GENERAL, TOPIC, App, cli, daimon_deploy, report, wait
from j_topic_open import Host, host_entry, opener_stops, opener_works, run_cases


class Being(Host):
    """A host whose being has no Telegram: its model has no relay, and says so."""

    def __init__(self, x, home, accepted):
        super().__init__(x, home, accepted)
        for relay in self.units.glob('*-relay.service'):
            relay.unlink()
        for unit in self.units.glob('*.service'):
            unit.write_text(''.join(line for line in unit.read_text().splitlines(True) if 'relay' not in line))
        for of in ('telegram', 'telegram_pacing_ms', 'relay_secret'):
            del self.entry[of]
        self.entry['app_home'] = GENERAL
        host_entry.private(pathlib.Path(self.entry['human_identity']), {'name': 'Person', 'identifiers': [{'client': 'web', 'id': '100'}]})
        self.model()


@contextlib.contextmanager
def being(new, accepted=True, before=lambda h: None, runs=True):
    short = tempfile.TemporaryDirectory(prefix='o-', dir='/tmp')
    home = pathlib.Path(short.name)
    h = None
    with App(new, f'{home}/.local/state/daimon-t{{thread}}/door/door.sock') as x:
        host = types.SimpleNamespace(root=home / 'host', j=x.j, store=x.store, chat='100', rewrite=TOPIC, bot=types.SimpleNamespace(api='http://127.0.0.1:1/bot0:none'))
        try:
            h = Being(host, home, accepted)
            before(h)
            if runs:
                h.start_timer()
            yield x, h
            report('no Telegram', {'asked': x.j.telegram_methods, 'sent': x.j.messages, 'relays': [p.name for p in h.units.glob('*relay*')]}, {'asked': [], 'sent': [], 'relays': []})
        except BaseException:
            print(h.tail() if h else '', *(e.tail() for e in x.entries), sep='\n', file=sys.stderr)
            raise
        finally:
            if h:
                h.close()
            short.cleanup()


def accepted(x):
    with contextlib.closing(sqlite3.connect(x.store)) as db:
        return db.execute("SELECT 1 FROM meta WHERE key = 'common_topic'").fetchone()


def garden(x):
    """The Topic that the person asks for in the general: its key."""
    x.write('Open it [fixture:create_topic=Garden]')
    key = wait('the Topic', lambda: next((k for k in x.listed() if k not in (GENERAL, TOPIC, '100:7')), None))
    wait('it is the new core\'s', lambda: cli(x.store, 'owner', key)['engine'] == 'new')
    return key


def t1():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        key = garden(x)
        ident = x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        name = f't{key.split(":")[1]}'
        wait('it is open', lambda: h.record(name)['state'] == 'open', 60)
        entry = json.loads((h.state / f'daimon-{name}/entry.json').read_text())
        report('T1 a Topic that the person asks for in the app opens by itself and answers there', {
            'home': entry['app_home'], 'of Telegram': sorted({'telegram', 'relay_secret'} & entry.keys()), 'answers': len(x.answers('A-in-the-garden', key)),
            'alerts': h.told()}, {'home': GENERAL, 'of Telegram': [], 'answers': 1, 'alerts': []})
        assert ident


def t2():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General', ask_outside=True)
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        key = garden(x)
        thread = key.split(':')[1]
        # Nobody opened it yet: that is said, and nothing waits.
        early = x.b.client.post('/api/interaction/inputs', headers=x.b.headers, json={'id': str(uuid.uuid4()), 'binding': x.b.binding, 'text': '#Garden /status'})
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        [chosen] = [row['destination'] for row in x.b.get('/api/gateway/v1/topics')['sessions'] if row['audio_key'] == key]
        asked = lambda: x.answers('Status of Garden')  # noqa: E731
        x.b.text('/status', chosen)
        wait('it is answered where it was asked', lambda: len(asked()) == 1, 60)
        x.write('#Garden /status')
        wait('by its name too', lambda: len(asked()) == 2, 60)
        # By a name that only the Gateway knows: it admits the commission.
        does = h.home / 'does-roses'
        does.write_text('[fixture:reply=the roses are done,declare=complete]')
        once = h.home / 'asks-roses'
        once.write_text(f'[fixture:consult=t{thread},consulted_script={does}]')
        x.write(f'See to the roses [fixture:script={once}]')
        core = h.state / f'daimon-t{thread}/core/core.sqlite'
        def had():
            with contextlib.closing(sqlite3.connect(f'file:{core}?mode=ro', uri=True, timeout=20)) as db:
                return db.execute("SELECT count(*) FROM docs WHERE kind = 'original' AND json_extract(body, '$.text') LIKE '%See to the roses%'").fetchone()[0]
        wait('the commission is there', had, 90)
        served = daimon_deploy.canary(x.j.binary, str(x.j.config), {'target': 'Garden', 'timeout_seconds': 60})
        time.sleep(3)
        with contextlib.closing(sqlite3.connect(f'file:{x.db}?mode=ro', uri=True, timeout=20)) as db:
            here = db.execute("SELECT codex_thread_id, (SELECT count(*) FROM turns WHERE session_id = s.id) FROM sessions s WHERE chat_id = 100 AND thread_id = ?", (int(thread),)).fetchall()
        report('T2 a Topic that was born on the new core has /status in the app, is commissioned and takes a canary, with nothing of it ever run in this Gateway', {
            'before it opened': [early.status_code, 'not opened yet' in early.text], 'status': len(asked()), 'commissioned': had(), 'canary': served['state'], 'here': here, 'alerts': h.told()},
            {'before it opened': [409, True], 'status': 2, 'commissioned': 1, 'canary': 'verified', 'here': [(None, 0)], 'alerts': []})


def t3():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        # As the entry of a release from before `app_home`, whatever it is asked.
        h.instead('core-one', '''case "$*" in *daimon-t*) echo '{"ok":false,"state":0,"incompatible":true,"error":"the configuration: unknown field `app_home`"}'; exit 1;; esac''')
        key = garden(x)
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        # Where the app has its person, under the name of the Topic.
        told = lambda: x.answers('could not be opened')  # noqa: E731
        wait('the person is told', told, 400)
        early = len(x.answers('A-in-the-garden', key))
        bad = h.releases / 'core-one/bin'
        (bad / 'the-daimon-entry').rename(bad / 'daimon-entry')
        h.sums('core-one')
        name = f't{key.split(":")[1]}'
        assert h.do('retry', name).returncode == 0, h.said[-1:]
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        wait('the alert ends', lambda: h.told()[-1][2] == 'resolved', 60)
        report('T3 one that cannot open is told in the app, once, and answers when it is repaired', {
            'told': [t['text'].startswith('#Garden: ') for t in told()], 'early': early, 'answers': len(x.answers('A-in-the-garden', key)), 'alerts': len({c for c, *_ in h.told()})},
            {'told': [True], 'early': 0, 'answers': 1, 'alerts': 1})


def t4():
    with being((GENERAL, TOPIC), before=lambda h: h.configure(), runs=False) as (x, h):
        x.entry(GENERAL, 'General')
        key = garden(x)
        name = f't{key.split(":")[1]}'
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        early = (len(x.answers('A-in-the-garden', key)), (h.state / f'daimon-{name}/entry.json').exists())
        h.start_timer()
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 180)
        report('T4 a Topic from before the opener ran is in the app from its birth, and opens once that runs', {
            'before': early, 'listed': key in x.listed(), 'answers': len(x.answers('A-in-the-garden', key)), 'alerts': h.told()},
            {'before': (0, False), 'listed': True, 'answers': 1, 'alerts': []})


def t7():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        x.entry(TOPIC, 'Rewrite')
        x.j.stop()
        x.j.config.write_text(x.j.config.read_text() + f'[engine_flag.goes_on]\n"100:7" = "{TOPIC}"\n')
        x.j.start()
        x.j.wait_control_socket(x.j.socket)
        told = lambda: [t['text'] for k in (GENERAL, '100:7') for t in x.answers('Nobody answers in this conversation any more', k)]  # noqa: E731
        x.write('#Alpha Which word? [fixture:reply=A-tamarind]')
        wait('they are told', told, 60)
        x.write('#Alpha And now?')
        time.sleep(15)
        rows = sqlite3.connect(x.store).execute("SELECT count(*), (SELECT count(*) FROM journal WHERE conversation = '100:7') FROM told WHERE conversation = '100:7'").fetchall()
        report('T7 one where nobody answers says so in the app and names no other, and what was sent to it is kept', {
            'told': len(told()), 'where': all('another of your conversations' in t and 'Rewrite' not in t for t in told()), 'kept': rows, 'alerts': h.told(),
            'owner': cli(x.store, 'owner', '100:7')['engine'], 'answers': sum(len(x.answers('A-tamarind', k)) for k in (GENERAL, '100:7'))},
            {'told': 2, 'where': True, 'kept': [(2, 0)], 'alerts': [], 'owner': None, 'answers': 0})


def t8():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        key = garden(x)
        name = f't{key.split(":")[1]}'
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        wait('it is closed', lambda: h.do('close', name).returncode == 0, 200)
        opener_stops(x, h)
        x.write('#Garden And now? [fixture:reply=A-and-now]')
        told = lambda: [t['text'] for k in (GENERAL, key) for t in x.answers('I could not open this Topic yet', k)]  # noqa: E731
        wait('they are told that nobody opens it', told, 150)
        time.sleep(15)
        silent = {'told': len(told()), 'answers': len(x.answers('A-and-now', key))}
        opener_works(h)
        wait('it opens and answers', lambda: x.answers('A-and-now', key), 200)
        report('T8 whoever opens the Topics stops: who waits is told in the app, once, and is answered when that works again', {
            **silent, 'after': [len(told()), len(x.answers('A-and-now', key))]}, {'told': 1, 'answers': 0, 'after': [1, 1]})


if __name__ == '__main__':
    run_cases({'T1': t1, 'T2': t2, 'T3': t3, 'T4': t4, 'T7': t7, 'T8': t8}, 4)
