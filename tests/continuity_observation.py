"""Engine-neutral observation of a journey's outcome (core-spec §2.1, rule 3).

A journey observes what the human saw (the fake surfaces), what the harness
received (the fixture workers' native records) and, through this module, the
conversation's continuity bundle: `continuity export` of the journey's store,
read from a snapshot and never written. It does not read the engine's tables.

`round_trip` is the M1 gate at the end of a journey run: every conversation
exports from a snapshot, verifies clean against the same engine, restores into
an empty scratch store that verifies exactly, and every original the test sent
is found in exactly one restored bundle (an expected result built from the
test's originals, not from the exporter's output).
"""
import collections
import gzip
import json
import pathlib
import subprocess
import tempfile

TIMEOUT = 120


def _run(binary, *args):
    result = subprocess.run([str(binary), 'continuity', *map(str, args)], capture_output=True, text=True,
                            timeout=TIMEOUT, stdin=subprocess.DEVNULL)
    assert result.returncode == 0, (args[0], result.returncode, result.stdout[-4000:], result.stderr[-2000:])
    return json.loads(result.stdout)


def _bundle(path):
    with gzip.open(path) as handle:
        return json.load(handle)


def export(binary, store, topic, chat=100):
    """One conversation's bundle, read-only from the live journey store."""
    with tempfile.TemporaryDirectory(prefix='continuity-observe-') as tmp:
        out = pathlib.Path(tmp) / 'bundle.json.gz'
        _run(binary, 'export', '--store', store, '--topic', f'{chat}:{topic}', '--out', out, '--floor-gb', '0')
        return _bundle(out)


def originals(bundle):
    return {o['ref']: o for o in bundle['contract']['originals']}


def telegram_outcome(binary, store, update, topic, chat=100):
    """The engine-neutral outcome of a Telegram original: settled, held, in_flight,
    retained_unsent, uncertain, refused or interrupted (None if not received)."""
    found = originals(export(binary, store, topic, chat)).get(f'telegram:{update}')
    return found and found['outcome']


def turns(binary, store, topic, chat=100):
    return export(binary, store, topic, chat)['contract']['history']['turns']


def stop_operations(binary, store, topic, chat=100):
    return export(binary, store, topic, chat)['contract']['stop']


def running(binary, store, topic, chat=100):
    """A turn of this conversation is running (the session is busy)."""
    return export(binary, store, topic, chat)['contract']['native']['running']


def outcome(binary, store, ref, topic, chat=100):
    """The engine-neutral outcome of any original of a conversation, by its
    reference: 'conversation:<id>' for a web original, 'telegram:<update>'."""
    found = originals(export(binary, store, topic, chat)).get(ref)
    return found and found['outcome']


def original_refs(binary, store):
    """Every original of every conversation, counted: nothing fabricated or lost."""
    with tempfile.TemporaryDirectory(prefix='continuity-observe-') as tmp:
        out = pathlib.Path(tmp) / 'bundles'
        _run(binary, 'export', '--store', store, '--all', '--out', out, '--floor-gb', '0')
        refs = collections.Counter()
        for path in out.glob('*.json.gz'):
            refs.update(o['ref'] for o in _bundle(path)['contract']['originals'])
        return refs


def round_trip(binary, store, sent=()):
    """Export, verify, restore and compare every conversation of a journey store.

    `sent` is the test's own record of the Telegram originals it sent to a
    conversation, as (update_id, topic) pairs. Returns {topic: bundle}."""
    store = pathlib.Path(store)
    if not store.exists():
        return {}
    with tempfile.TemporaryDirectory(prefix='continuity-round-trip-') as tmp:
        tmp = pathlib.Path(tmp)
        snapshot = tmp / 'snapshot.sqlite'
        _run(binary, 'snapshot', '--store', store, '--out', snapshot, '--floor-gb', '0')
        exported = _run(binary, 'export', '--store', snapshot, '--all', '--out', tmp / 'bundles', '--floor-gb', '0')
        assert exported['conversations_with_losses'] == 0, exported
        bundles = {}
        for path in sorted((tmp / 'bundles').glob('*.json.gz')):
            report = _run(binary, 'verify', path, '--store', snapshot, '--exact')
            assert report['ok'] is True, report
            restored = _run(binary, 'restore', path, '--into', tmp / 'restored' / path.name.split('.')[0], '--floor-gb', '0')
            assert restored['ok'] is True, restored
            bundle = _bundle(path)
            bundles[bundle['conversation']['thread']] = bundle
    seen = collections.Counter(o['ref'] for b in bundles.values() for o in b['contract']['originals'])
    for update, topic in sent:
        if topic in bundles:
            assert seen[f'telegram:{update}'] == 1, ('original lost or duplicated', update, topic, seen[f'telegram:{update}'])
    return bundles
