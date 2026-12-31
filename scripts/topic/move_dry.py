#!/usr/bin/env python3
"""Which Topics of the old engine would move at their next message with this release, and why the others would not (#1778). It changes nothing.

  move_dry.py --config DRAFT --bin DIR [--missing LIST] [CHAT:THREAD ...]     all of them, or these

DRAFT is the open-topic.json as it would be, with its `moves` (move_topic.py); it does not have to be installed. DIR has the binaries of the release
to come: daimon-engine-flag, daimon-entry and telecodex, of one commit. `gateway_program` in DRAFT is what exports, if not that telecodex. One line for each Topic, with its thread only and no text of anybody:

  passes       it would get leave
  why, lacks   why it would not, and the rows of the catalog that its report lacks, with the use that asks for each. servers_lost: what `mcp-per-topic` is about,
               and servers_elsewhere: what it had in a harness that is not the one of its entry, by harness: named, and held by none
  goals        whose they are and in what state, never what they say. goal_off: its next message would take off one that is at work.
               goal_at_work, at the end, has every Topic with one, also of those that stay

  exports      its export comes out, and what of it was already missing is in the list. missing: how many
  left         what the old engine never finished for it: closed, asked (it crosses), cut, travels (a delivery that may carry words of a person),
               told (how many conversations are told, once each), and of the closed and the travelling, the deliveries of the Gateway by kind

--missing measures again which voices the old store lacks, with neither the clip nor, in moves.media_archive, its copy, and writes them in LIST, one by
one with their digest and the date: it is what `moves.missing` takes. A person looks at it before it is used: what is not in it stops its Topic.

It is what move_topic.py measures, with the live state read only, and nothing is judged in the live flag store: a class is judged in an empty store
of its own, in a directory that is deleted at the end. No entry, Gateway or app-server is started. It takes for granted, and it is said here because
it is not measured: that the run of this commit passes, that new Topics open by themselves by then, that the machine has room, and that the models
have the settings they have now. Codex's goals are read where Codex keeps them, not asked of it.
"""
import argparse
import collections
import contextlib
import gzip
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import open_topic  # noqa: E402
import topic_acceptance as gate  # noqa: E402
from move_topic import Moves, Stays  # noqa: E402


class Host(open_topic.Host):
    def __init__(self, conf, binaries, work):
        super().__init__({**conf, 'disk_gb': 1})  # of the exports it deletes at once
        self.live, self.binaries, self.work = self.entry['flag_store'], binaries, work
        self.wanted = gate.flag(binaries / 'daimon-engine-flag')[1]
        self.lost, self.elsewhere, self.doors = [], {}, {'on': True, 'gateway': True}

    def flagged(self, what, *args):
        if what == 'owners':
            return [[key, {'engine': engine}] for key, engine in self.read(self.live, 'SELECT conversation, engine FROM owners')]
        if what == 'class':
            done = open_topic.run(self.binaries / 'daimon-engine-flag', self.work / 'flag.sqlite', what, *args)
            if done.returncode:
                raise open_topic.Broken(json.loads(done.stdout)['error'])
            return json.loads(done.stdout)
        raise AssertionError(f'{what} is not for a dry run')

    def post(self, *_):
        raise AssertionError('a dry run says nothing')

    def report(self, key, entry, out, given_to, *own):
        """The report of a Topic for the binaries' commit, as if its run had passed."""
        sessions = own[own.index('--session') + 1:] if '--session' in own else ()
        own = own[:len(own) - len(sessions) - bool(sessions)]
        logs = self.conf['moves'].get('mcp_logs', ())
        if own != tuple(a for d in logs for a in ('--mcp-logs', d)):
            raise Stays('it has a report of its own (moves.own), which is made by hand')
        try:
            made = gate.make(key, gate.read_entry(entry), self.conf['old_store'], self.conf['gateway'], self.wanted, self.wanted, sessions=sessions, new_topics=self.doors, mcp_logs=logs)
            open_topic.private(out, json.dumps(made))
            self.lost, self.elsewhere = made['mcp_servers']['lost'], made['mcp_servers']['elsewhere']
            code, said = gate.judge(self.binaries / 'daimon-engine-flag', key, out, None, None)
        except (ValueError, KeyError) as e:
            code, said = 1, {'error': f'no report: {e}'}
        return subprocess.CompletedProcess([], code, '' if code else json.dumps(said), said['error'] if code else '')


class Dry(Moves):
    def __init__(self, host, missing=None):
        super().__init__(host, open_topic)
        self.listed = missing
        if missing:
            self.list_ = {'measured_at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), 'store': str(host.conf['old_store']), 'items': []}
            self.write_list()
            self.conf['missing'] = str(missing)
        self.work, self.program = host.work, host.conf.get('gateway_program') or host.binaries / 'telecodex'

    def like(self, harness, key):
        """The live one: that it runs another release now is what the new one changes."""
        name = self.conf['models'].get(key) or self.conf['models'].get(harness)
        if not name:
            raise Stays(f'no Topic is named as the model of one of {harness} (moves.models)')
        return self.t.Model(name)

    def runs(self, key):
        return False  # here all that holds it is wanted: its export says that one too

    def movable(self, bundle):
        return self.t.run(self.host.binaries / 'daimon-entry', 'movable', bundle, bundle.with_name('pending.json'), timeout=120)

    def write_list(self):
        open_topic.private(self.listed, json.dumps(self.list_, indent=1) + '\n')

    def export(self, key, *more):
        """An export, and with `--missing` what it lacks put in the list, once: then it has to come out."""
        for again in (bool(self.listed), False):
            done = self.t.run(self.program, 'continuity', 'export', '--config', self.gateway, '--topic', key, *more, timeout=240)
            if not done.returncode:
                self.lacked = sum(b['summary'].get('missing_since_before', 0) for b in json.loads(done.stdout)['bundles'])
                return json.loads(done.stdout)
            said = json.loads(done.stdout)['bundles'][0] if done.stdout.startswith('{') else {}
            losses = said.get('losses', [])
            if not (again and losses and all(x.get('gone') for x in losses) and not said.get('inconclusive')):
                break
            self.list_['items'] += [{'conversation': key, **{k: x[k] for k in ('item', 'ref', 'sha256', 'has_text', 'reason')}} for x in losses]
            self.write_list()
            pathlib.Path(more[more.index('--out') + 1]).unlink(missing_ok=True)
        what = collections.Counter(x.get('reason') or x.get('error') for x in losses + said.get('inconclusive', []))
        raise Stays(f'its export does not come out: {dict(what) or done.stderr.strip()[-300:]}')

    def exported(self, key, *more):
        out = self.work / 'probe.json.gz'
        out.unlink(missing_ok=True)
        try:
            self.export(key, '--out', out, '--floor-gb', str(int(self.host.conf['disk_gb'])), *self.media(), *more)
            return out, json.loads(gzip.decompress(out.read_bytes()))
        except BaseException:
            out.unlink(missing_ok=True)
            raise

    def continuity(self, what, key, *more):
        """`goals` with nobody asked: the live command starts Codex's app-server."""
        if what == 'export':
            return self.export(key, *more)
        if what != 'goals':
            return super().continuity(what, key, *more)
        chat, thread = key.split(':')
        out, bundle = self.exported(key)
        out.unlink()
        native, reads, unread = bundle['contract']['native']['effective'], {}, None
        store = self.host.conf['old_store']
        if native and native.get('session') and native['harness'] == 'claude':
            unread = 'by goal-read.py'
        elif native and native.get('session'):
            reads[native['session']] = {'goal': self.codex(native['session']) if native['harness'] == 'codex' else None}
        gateway = self.host.read(store, 'SELECT objective, status FROM gateway_goals WHERE chat_id = ? AND thread_id = ?', chat, thread)
        sessions = self.host.read(store, "SELECT DISTINCT t.native_thread_id FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.chat_id = ? AND s.thread_id = ?"
                                  " AND t.execution_harness = 'claude' AND t.native_thread_id IS NOT NULL ORDER BY 1", chat, thread)
        return {'gateway': dict(zip(('objective', 'status'), gateway[0], strict=True)) if gateway else None, 'reads': reads, 'unread': unread,
                'native': {'harness': native['harness'], 'session': native['session']} if native and native.get('session') else None, 'sessions': [s for s, in sessions]}

    def codex(self, session):
        home = pathlib.Path(os.environ.get('CODEX_HOME') or pathlib.Path.home() / '.codex')
        found = sorted(home.glob('goals_*.sqlite'), key=lambda p: int(p.stem.split('_')[1]))
        if not found:
            raise Stays('the goals of Codex are not where it keeps them')
        rows = self.host.read(found[-1], 'SELECT objective, status, token_budget, tokens_used, time_used_seconds, created_at_ms, updated_at_ms FROM thread_goals WHERE thread_id = ?', session)
        if not rows:
            return None
        goal = dict(zip(('objective', 'status', 'tokenBudget', 'tokensUsed', 'timeUsedSeconds', 'createdAt', 'updatedAt'), rows[0], strict=True))
        words = goal['status'].split('_')
        return {**goal, 'threadId': session, 'status': words[0] + ''.join(w.title() for w in words[1:]), 'createdAt': goal['createdAt'] // 1000, 'updatedAt': goal['updatedAt'] // 1000}

    def said(self, key, title):
        at = self.work / key.split(':')[1]
        self.host.lost, self.host.elsewhere, self.lacked = [], {}, None
        self.measure(key, title)
        v, held = self.verdict(key), self.excluded(key)
        lacks = re.findall(r'^- (\S+) \(used: ([^)]*)\)', v['why'] or '', re.M)
        why = [held] if held else []
        if lacks:
            why.append('its report')
            try:  # a measure ends at the first thing; here the rest is wanted too
                self.bundle(key, self.goals(key)[1], at / 'probe.json.gz')
                v['left'] = self.closes(at)
            except (Stays, OSError, ValueError, subprocess.SubprocessError) as e:
                why.append(str(e))
        elif v['why']:
            why.append(re.sub(r'\s+', ' ', v['why']))
        for path in at.iterdir():
            path.unlink()
        goals, passes = v.get('goals') or [], v['moves'] and not held
        return {'topic': key.split(':')[1], 'passes': passes, 'why': why, 'lacks': {row: used for row, used in lacks}, 'servers_lost': self.host.lost, 'servers_elsewhere': self.host.elsewhere, 'seconds': v['seconds'], 'harness': v.get('harness'), 'class': v.get('class'), 'goals': goals, 'earlier_goals': v.get('earlier_goals'), 'earlier_goals_unread': v.get('earlier_goals_unread'), 'left': v.get('left'), 'last_exchange': v.get('last_exchange'), 'exports': self.lacked is not None, 'missing': self.lacked,
                # It ends with its next message, or would if the rest did not hold it.
                'goal_off': passes and any(g['status'] == 'active' for g in goals)}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--config', type=pathlib.Path, required=True)
    p.add_argument('--bin', type=pathlib.Path, required=True)
    p.add_argument('--missing', type=pathlib.Path)
    p.add_argument('topics', nargs='*', metavar='CHAT:THREAD')
    a = p.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='move-dry-') as work, contextlib.redirect_stderr(sys.stderr):
        dry = Dry(Host(json.loads(a.config.read_text()), a.bin.resolve(), pathlib.Path(work)), a.missing and a.missing.resolve())
        started, total = time.time(), []
        for key, title in dry.topics():
            if not a.topics or key in a.topics:
                total.append(dry.said(key, title))
                print(json.dumps(total[-1], ensure_ascii=False), flush=True)
        print(json.dumps({'commit': dry.host.wanted['commit'], 'topics': len(total), 'pass': sum(t['passes'] for t in total), 'goal_off': [t['topic'] for t in total if t['goal_off']],
                          'goal_at_work': [t['topic'] for t in total if any(g['status'] == 'active' for g in t['goals']) or any(w.startswith('GOAL: ') and '(active)' in w for w in t['why'])],
                          'left': {k: sum((t['left'] or {}).get(k, 0) for t in total) for k in ('closed', 'asked', 'cut', 'travels', 'told')},
                          'deliveries': dict(sum((collections.Counter((t['left'] or {}).get('deliveries')) for t in total), collections.Counter())), 'do_not_export': [t['topic'] for t in total if not t['exports']], 'missing': sum(t['missing'] or 0 for t in total),
                          'seconds': round(time.time() - started)}))


if __name__ == '__main__':
    main()
