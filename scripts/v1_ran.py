#!/usr/bin/env python3
"""Records which cases a suite ran and passed, from the suite's own output,
for the v1 acceptance check (scripts/v1_acceptance.py --ran).

  SUITE_COMMAND 2>&1 | python3 -B scripts/v1_ran.py OUT SUITE

Every line is passed through. A passed case is appended to OUT as
`SUITE<TAB>CASE`, read from what the runner prints for it, so the runner owns
the list of its cases:

- `PASS <case>` (journeys, kit, Claude, pool and conformance checks), with an
  optional trailing `(1.2s)`; under `run_all.py` the suite is the journey of
  the latest `== jNN_name.py: exit` header;
- `{"row": "<case>", ...}` (the entry and door journeys, after a row's checks);
- `test <path> ... ok` (cargo test: suite `cargo`) and
  `test_x (module.Class.test_x) ... ok` (unittest).

Exits with the status the pipe's writer cannot give: use `set -o pipefail`.
"""
import json
import re
import sys

PASS = re.compile(r'^PASS (.+?)(?: \(\d+(?:\.\d+)?s\))?$')
HEADER = re.compile(r'^== (\w+)\.py: exit')
CARGO = re.compile(r'^test (\S+) \.\.\. ok$')
UNITTEST = re.compile(r'^(test_\w+) \(.+\) \.\.\. ok$')


def cases(lines, suite):
    """(suite, case) for every passed case in a runner's output."""
    current = suite
    for line in lines:
        line = line.rstrip('\n')
        if m := HEADER.match(line):
            current = m.group(1)
        elif m := PASS.match(line):
            yield current, m.group(1)
        elif m := CARGO.match(line):
            yield 'cargo', m.group(1)
        elif m := UNITTEST.match(line):
            yield current, m.group(1)
        elif line.startswith('{"row": '):
            try:
                yield current, json.loads(line)['row']
            except (ValueError, KeyError):
                pass


def main():
    out, suite = sys.argv[1], sys.argv[2]

    def echoed():
        for line in sys.stdin:
            sys.stdout.write(line)
            sys.stdout.flush()
            yield line
    with open(out, 'a', encoding='utf-8') as f:
        for s, case in cases(echoed(), suite):
            f.write(f'{s}\t{case}\n')


if __name__ == '__main__':
    main()
