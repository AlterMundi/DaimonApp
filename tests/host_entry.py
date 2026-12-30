"""The configuration of an entry with the shape that a real host gives its model Topics, for the journeys that open
and move Topics: every setting that such an entry has is here, with a file of this test behind each path. A setting
that the real ones gain is added here too, or the gate is judged over what no host has."""
import json
import os
import pathlib
import sys
import uuid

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


# What reads the goal of a session of OTHER, in the release of the Gateway.
READER = 'adapters/claude/goal-read.py'
# The model that its person chose for Topic 60, as the old engine keeps it for each harness.
CHOSEN = {OTHER: "UPDATE sessions SET selection_harness='claude', selection_model='chosen-there' WHERE thread_id=60",
          HARNESS: "UPDATE sessions SET model='chosen-there', reasoning_effort='low' WHERE thread_id=60"}


def went_on(path, root, *asked_and_said, goal=None, apart=False):
    """A session of OTHER went on after a copy of it was made under `root`, which is newer all the same. With a goal, and with `apart` the copy went on too."""
    text = path.read_text()
    copy = root / path.parent.name / path.name
    line = lambda **more: json.dumps({'sessionId': path.stem, 'timestamp': '2026-12-28T11:00:00Z', **more}) + '\n'  # noqa: E731
    pair = lambda asked, said: ''.join(line(type=role, message={'role': role, 'content': [{'type': 'text', 'text': words}], **({'model': 'fixture-model', 'stop_reason': 'end_turn'} if role == 'assistant' else {})}) for role, words in (('user', asked), ('assistant', said)))  # noqa: E731
    more = pair(*asked_and_said)
    if goal:
        more += line(type='attachment', uuid='g', attachment={'type': 'goal_status', 'sentinel': True, 'met': False, 'condition': goal})
    private(path, text + more)
    private(copy, text + (pair('And the hedge?', 'Cut.') if apart else ''))
    os.utime(path, (1, 1))


def goes_on_in_other(text, home, topics):
    """A gateway.toml that has the next turn of these Topics in OTHER, whatever their last one ran on. Its worker has a profile, and its sessions no console."""
    private(home / '.config/dm-claude-console/topics.json', {})
    profile = private(home / 'owner/worker.json', {'model': 'of-the-worker', 'effort': 'medium', 'mcpServers': {}})
    return other_worker(text, '--session-selection-v1', '--profile', profile) + ''.join(
        f'[[interaction.targets]]\nname="Of{t}"\ntopic_id={t}\nharness="{OTHER}"\n' for t in topics)


def last_turn(root, harness, own, thread, said):
    """The transcript under `root` of the last session of a Topic in that harness, as the harness keeps it. `own` is its session in HARNESS.
    (its native session, what the old engine's store has then: [(statement, arguments)])"""
    asked, at = 'Remember the word tamarind', '2026-12-28T10:00:00Z'
    if harness == HARNESS:
        session, statements, path = own, [], root / f'2026/12/28/rollout-2026-12-28T10-00-00-{own}.jsonl'
        lines = [{'type': 'response_item', 'timestamp': at, 'payload': {'type': 'message', 'role': role, 'content': [{'text': text}]}} for role, text in (('user', asked), ('assistant', said))]
    else:
        session = str(uuid.uuid4())
        path = root / f'-topic-{thread}/{session}.jsonl'
        statements = [("UPDATE turns SET execution_harness=?, native_thread_id=? WHERE session_id=(SELECT id FROM sessions WHERE thread_id=?)", (harness, session, thread)),
                      ('UPDATE sessions SET codex_thread_id=NULL WHERE thread_id=?', (thread,))]
        lines = [{'type': role, 'sessionId': session, 'timestamp': at, 'message': {'role': role, 'content': content}}
                 for role, content in (('user', asked), ('assistant', [{'type': 'text', 'text': said}]))]
    private(path, ''.join(json.dumps(line) + '\n' for line in lines))
    return session, statements
