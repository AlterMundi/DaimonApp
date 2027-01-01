"""Count a Claude session's unfinished work: its own turn and its subagents, read from their transcripts.

A turn the harness opens by itself (a background result) is not a core turn, so it is only visible here.
Finished = the last message is the assistant's with stop_reason end_turn, unchanged for 120 s. 6 h bound.

The age is that of the last record written, not of the file: a move of the session to another account copies
every transcript, gives each copy a new date and leaves the old one behind. Of several copies of one transcript,
only the one with the newest record counts. Without a readable date in the records, the file's date is used.

usage: claude-unfinished.py SESSION [CONFIG_FOLDER...] [-v]   (patterns; with none, the folders of the rotation of accounts)
"""
import datetime, glob, json, os, sys, time
folders = [a for a in sys.argv[2:] if a != '-v'] or [os.path.expanduser('~/.local/state/claude-altermundi/*/config')]
bases = [f'{folder}/projects/*/{sys.argv[1]}' for folder in folders]
newest = {}
for f in sorted({f for base in bases for end in ('.jsonl', '/subagents/*.jsonl') for f in glob.glob(base + end)}):
    if time.time() - os.path.getmtime(f) > 6 * 3600:
        continue    # nothing was written in it since then, so no record is newer
    last, at = None, 0
    for line in open(f, errors='replace'):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        if not isinstance(d, dict):
            continue
        try:
            at = max(at, datetime.datetime.fromisoformat(d['timestamp']).timestamp())
        except (KeyError, TypeError, ValueError):
            pass
        if d.get('type') in ('user', 'assistant') and not d.get('isSidechain', False) or '/subagents/' in f and d.get('type') in ('user', 'assistant'):
            last = d
    at = at or os.path.getmtime(f)
    name = os.path.basename(f)
    if name not in newest or at >= newest[name][0]:
        newest[name] = (at, last)
n = 0
for name, (at, last) in newest.items():
    age = time.time() - at
    if age > 6 * 3600:
        continue
    done = last and last['type'] == 'assistant' and last['message'].get('stop_reason') == 'end_turn'
    if age < 120 or not done:
        n += 1
        if '-v' in sys.argv:
            print(name, int(age), file=sys.stderr)
print(n)
