"""Watches the alerts of a being: `python3 -I RELEASE/alerts --config FILE`, one process for each being.

With `--state` it says how the one that runs is, by what it wrote at its last look. With `--settle DELIVERY OUTCOME`
somebody who looked says what came of a notice of `deliveries_unknown`: `failed`, nobody was told, or `uncertain`, it
cannot be known. The one that runs gives it to the service, and it is not told again.
"""
import argparse
import fcntl
import json
import os
from pathlib import Path
import signal
import sqlite3
import sys
import threading
import tomllib

HERE = Path(__file__).parent
sys.path[0] = str(HERE.resolve().parent)  # Of this release, however it was started.

from alerts.being import Being  # noqa: E402
from alerts.client import AlertsUnavailable, Client  # noqa: E402
from alerts.meter import Meter  # noqa: E402
from alerts.private import private_directory  # noqa: E402
from alerts.receiver import Receiver, daimon_file, looked, person_file, receiving_of, settle  # noqa: E402


def release():
    """Which files serve at the path by which this was started: a release that is set as current changes them."""
    try:
        at = os.stat(HERE)
        return at.st_dev, at.st_ino
    except FileNotFoundError:
        return None


def watch(config):
    # One for each being. What it holds ends with this process.
    only = open(private_directory(private_directory(config['state_dir']) / 'alerts') / 'watching', 'w')
    fcntl.flock(only, fcntl.LOCK_EX | fcntl.LOCK_NB)
    of = release()
    being = Being(config)
    receiver = Receiver(config, being)
    meter = Meter(config, being) if config.get('traffic', {}).get('enabled') is True else None
    ended = threading.Event()
    for name in (signal.SIGTERM, signal.SIGINT):
        signal.signal(name, lambda *_: ended.set())
    running = [each for each in (meter, receiver) if each is not None]
    try:
        for each in running:
            each.start()
        # A thread that ended by itself leaves what it wrote to grow old. The unit starts it all again, as it does
        # when another release serves.
        while release() in (of, None) and not ended.wait(5):
            if not all(each.thread.is_alive() for each in running):
                return 1
        return 0
    finally:
        for each in reversed(running):
            each.close()  # What it is doing ends first, however this ends.


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--config', required=True)
    parser.add_argument('--state', action='store_true')
    parser.add_argument('--settle', nargs=2, metavar=('DELIVERY', 'OUTCOME'))
    args = parser.parse_args()
    try:
        config = tomllib.loads(Path(args.config).read_text())
        if config['alerts'].get('enabled') is not True:
            raise ValueError('not enabled')
        if args.settle:
            settled = settle(config, *args.settle)
            print(json.dumps({'state': 'settled' if settled else 'not_unknown'}))
            return 0 if settled else 1
        if not args.state:
            return watch(config)
        receiving = receiving_of(Client(config['alerts']), config, Being(config))
        found = looked(config, receiving)
        serves = HERE.resolve().parent.name
        print(json.dumps({'state': found['state'], 'release': found.get('release'), 'current': serves, 'observed_at': found['observed_at'],
                          'observer_state': found.get('observer_state'), 'error': found.get('error'),
                          'open_incidents': len(found.get('incidents', ())),
                          'deliveries_behind_since': found.get('deliveries_behind_since'), 'deliveries_held': found.get('deliveries_held'), 'outage': found.get('outage'),
                          'deliveries_unknown': found.get('deliveries_unknown'),
                          'person_file': str(person_file(config, receiving)), 'daimon_file': str(daimon_file(config, receiving))}))
        return 0 if found['state'] == 'available' else 1
    except (ValueError, KeyError, OSError, AlertsUnavailable, sqlite3.Error) as error:
        # A network error may carry a credential in its address: only its kind is said.
        print(f'alerts: it cannot watch: {type(error).__name__}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
