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
import hashlib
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


def bundles(binary, store):
    """Every conversation's bundle, read-only from the live journey store."""
    with tempfile.TemporaryDirectory(prefix='continuity-observe-') as tmp:
        out = pathlib.Path(tmp) / 'bundles'
        _run(binary, 'export', '--store', store, '--all', '--out', out, '--floor-gb', '0')
        return [_bundle(path) for path in sorted(out.glob('*.json.gz'))]


def work_outcome(binary, store, ref):
    """The engine-neutral outcome of work handed to a conversation (a routed
    original, a session request or a return), by its reference."""
    for bundle in bundles(binary, store):
        for item in bundle['contract'].get('work', []):
            if item['ref'] == ref:
                return item['outcome']
    return None


def consultations(binary, store):
    """Every consultation (session request), once, with its state: pending,
    returned or withdrawn."""
    seen = {}
    for bundle in bundles(binary, store):
        for item in bundle['contract'].get('session_requests', []):
            seen[item['ref']] = item
    return list(seen.values())


def results_with_body(binary, store, body):
    """How many worker results carry exactly this text."""
    digest = hashlib.sha256(body.encode()).hexdigest()
    found = set()
    for bundle in bundles(binary, store):
        for item in bundle['contract'].get('results', []):
            if item['body_sha256'] == digest:
                found.add(item['ref'])
    return len(found)


def original_refs(binary, store):
    """Every original of every conversation, counted: nothing fabricated or lost."""
    with tempfile.TemporaryDirectory(prefix='continuity-observe-') as tmp:
        out = pathlib.Path(tmp) / 'bundles'
        _run(binary, 'export', '--store', store, '--all', '--out', out, '--floor-gb', '0')
        refs = collections.Counter()
        for path in out.glob('*.json.gz'):
            refs.update(o['ref'] for o in _bundle(path)['contract']['originals'])
        return refs


def check_expected(restored, sent, expected, web=()):
    """Compare what the restored stores hold with what the test admitted.

    `restored` maps (chat, thread) to the Counter of original refs read back
    from that conversation's restored store; `sent` lists the test's own
    Telegram originals as (chat, thread, update_id); `web` the originals its
    web client had accepted, as (chat, thread, input_id), with chat and thread
    None when the client chose another destination than its entry
    conversation; `expected` lists the conversations the test created. A
    missing conversation fails, and so does an original found anywhere but
    exactly once in its own conversation (exactly once overall when the
    conversation is not known to the client)."""
    for conversation in expected:
        assert conversation in restored, ('expected conversation missing after restore', conversation, sorted(restored))
    originals = [(chat, thread, f'telegram:{update}') for chat, thread, update in sent]
    originals += [(chat, thread, f'conversation:{ident}') for chat, thread, ident in web]
    for chat, thread, ref in originals:
        total = sum(c[ref] for c in restored.values())
        if chat is None:
            assert total == 1, ('web original lost or duplicated', ref, total)
            continue
        assert (chat, thread) in restored, ('conversation of a sent original missing', chat, thread, ref)
        here = restored[(chat, thread)][ref]
        assert here == 1 and total == 1, ('original lost, duplicated or in another conversation',
                                          chat, thread, ref, here, total - here)


def round_trip(binary, store, sent=(), expected=None, archive=None, web=()):
    """Export, verify, restore and compare every conversation of a journey store.

    `sent` is the test's own record of the Telegram originals it sent, as
    (chat, thread, update_id); `expected` the conversations it created
    (default: those of `sent`). The comparison reads the restored stores, not
    the exported bundles. Returns {(chat, thread): restored bundle}."""
    store = pathlib.Path(store)
    assert store.exists(), ('journey store missing', str(store))
    expected = set(expected if expected is not None else
                   {(c, t) for c, t, _ in sent} | {(c, t) for c, t, _ in web if c is not None})
    with tempfile.TemporaryDirectory(prefix='continuity-round-trip-') as tmp:
        tmp = pathlib.Path(tmp)
        snapshot = tmp / 'snapshot.sqlite'
        _run(binary, 'snapshot', '--store', store, '--out', snapshot, '--floor-gb', '0')
        media = ['--media-archive', archive] if archive else []
        exported = _run(binary, 'export', '--store', snapshot, '--all', '--out', tmp / 'bundles', '--floor-gb', '0', *media)
        assert exported['ok'] is True, exported
        restored = {}
        bundles = {}
        for path in sorted((tmp / 'bundles').glob('*.json.gz')):
            # No destination adapter in a journey: the verdict is the store's
            # (--store-only); a native goal read differently still fails.
            report = _run(binary, 'verify', path, '--store', snapshot, '--exact', '--store-only', *media)
            assert report['store_restored_exactly'] is True, report
            into = tmp / 'restored' / path.name.split('.')[0]
            again = _run(binary, 'restore', path, '--into', into, '--floor-gb', '0', '--store-only', *media)
            assert again['verify']['store_restored_exactly'] is True, again
            bundle = _bundle(path)
            key = (bundle['conversation']['chat'], bundle['conversation']['thread'])
            readback = tmp / 'readback' / path.name
            readback.parent.mkdir(exist_ok=True)
            _run(binary, 'export', '--store', into / 'state.sqlite', '--topic', f'{key[0]}:{key[1]}',
                 '--out', readback, '--floor-gb', '0', *media)
            restored[key] = collections.Counter(o['ref'] for o in _bundle(readback)['contract']['originals'])
            bundles[key] = bundle
    check_expected(restored, sent, expected, web)
    return bundles
