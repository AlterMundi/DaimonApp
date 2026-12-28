"""The configuration of an entry with the shape that a real host gives its model Topics, for the journeys that open
and move Topics: every setting that such an entry has is here, with a file of this test behind each path. A setting
that the real ones gain is added here too, or the gate is judged over what no host has."""
import json
import os
import pathlib
import sys

# The harness of the old engine's own turns there, and its host configuration.
HARNESS = 'codex'
# What that harness has on the host, and the names of the same in the entry's list (`RENAMED` of scripts/topic_acceptance.py).
OLD_SERVERS = ('hmk', 'matrix', 'mail', 'browser')
SERVERS = ('dmk_recall', 'dmk_curate', 'matrix_chat', 'mail', 'browser')
MCP_SERVER = pathlib.Path(__file__).resolve().parent / 'native_fixtures' / 'mcp_server.py'
BEING = 'dm:being:v1:' + 'A' * 43


def private(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text if isinstance(text, str) else json.dumps(text))
    path.chmod(0o600)
    return str(path)


def host_servers(home, names=OLD_SERVERS):
    """The servers that the old engine's harness has on this host, off ones too."""
    private(home / '.codex/config.toml', ''.join(f'[mcp_servers.{n}]\ncommand = "{n}"\n' for n in names) + '[mcp_servers.unused]\ncommand = "unused"\nenabled = false\n')


def servers(path, names=SERVERS):
    return private(path, {'servers': [{'name': n, 'command': sys.executable, 'args': [str(MCP_SERVER)], 'harnesses': [HARNESS, 'claude']} for n in names]})


def settings(home, state, general):
    """What an entry of a host has besides its own core, door and ports."""
    own, transcribe = home / 'owner', private(home / 'owner/transcribe.py', 'print(\'{"text": "said"}\')\n')
    os.makedirs(own / 'plugin/skills', exist_ok=True)
    return {
        'adapter': {'args': ['--option', 'model=fixture-model', '--option', 'effort=high'], 'mcp_servers': servers(state / 'mcp-servers.json'),
                    'plugins': [str(own / 'plugin')]},
        'core': {'consultation_deadline_ms': 7200000, 'automatic_limit': 500},
        'standing_identity': private(own / 'identity.md', 'I am the daimon of this test.\n'),
        'doctrine': private(own / 'doctrine.md', 'How the daimon of this test works.\n'),
        'body_orientation': private(own / 'EMBODIMENT.md', 'The body of this test.\n'),
        'display_name': 'Test body',
        'human_identity': private(own / 'HUMAN-IDENTITY.json', {'name': 'Person', 'identifiers': [{'client': 'telegram', 'id': '100'}]}),
        'labels_registry': private(own / 'labels.json', {'schema': 'dm.labels.registry/v1', 'beings': {BEING: 'testbeing'}, 'overrides': {}}),
        'voice': {'transcription_command': [sys.executable, '-I', transcribe], 'timeout_seconds': 60},
        'direction': {'files': [private(own / 'direction.md', 'Where this work goes.\n')]},
        'alerts': {'general': general, 'goal_after_seconds': 600},
    }


OTHER = 'claude'


def new_topics_on_other(text):
    """A gateway.toml whose owner gives new Topics the OTHER harness. The Gateway takes it with a worker of that harness, which gets no turn here."""
    assert text.count('[interaction]\n') == 1
    return other_worker(text.replace('[interaction]\n', f'[interaction]\nnew_topic_harness = "{OTHER}"\n'))


def other_worker(text, *more):
    """A gateway.toml with a worker of the OTHER harness, which gets no turn here; `more` arguments of its command."""
    never = [sys.executable, '-c', 'raise SystemExit(1)']
    return text + f'''
[interaction.claude_foreground]
worker_command = {json.dumps([*never, *more])}
interaction_direct = true
[interaction.claude_foreground.transport]
command = {json.dumps(never)}
source = {{kind="body",being_ref="{BEING}",embodiment_id="{"b" * 8}-0000-4000-8000-000000000000"}}
timeout_seconds = 5
'''
