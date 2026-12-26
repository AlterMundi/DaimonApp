"""Every commit of DMK that a workflow checks out is one of its releases, not a branch."""
from pathlib import Path
import re
import subprocess
import sys

REPO = 'AlterMundi/daimon-memory-kit'
pins = {}
for path in Path('.github/workflows').glob('*.yml'):
    for ref in re.findall(rf'repository: {REPO}\n\s+ref: (\S+)', path.read_text()):
        pins.setdefault(ref, path.name)
if not pins:
    sys.exit(f'no workflow pins {REPO}')
tags = {line.split()[0] for line in subprocess.run(
    ['git', 'ls-remote', '--tags', f'https://github.com/{REPO}'], check=True, capture_output=True, text=True, timeout=120).stdout.splitlines()}
if wrong := {ref: name for ref, name in pins.items() if ref not in tags}:
    sys.exit(f'not a release of DMK: {wrong}. Move the pin to the commit of the tag')
print(f'{len(pins)} pinned, all released')
