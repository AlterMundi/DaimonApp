"""The old engine of a host whose deploy canary is a Topic that ran a harness before: the slot
of a harness that the host does not use runs the echo (docs/daimon-deploy.md, Canary)."""
import json
import pathlib
import sys

ECHO = pathlib.Path(__file__).resolve().parents[1] / 'deploy/daimon-deploy/canary_worker.py'
SLOT = 'goose'
OF_TARGET = f'harness = "{SLOT}"\n'


def command(echo=ECHO):
    return json.dumps([sys.executable, '-B', str(echo)])


def config(root, topic):
    """The target `Canary` and its slot, for the Gateway's configuration."""
    being, body, status = 'dm:being:v1:' + 'A' * 43, 'test-body', root / 'body-status.py'
    said = {'schema': 'dm.runtime.status/v1', 'integrity': 'ok', 'being_ref': being, 'manifest_hash': 'a' * 64,
            'local_origin': {'embodiment_id': body, 'incarnation_id': 'test'}}
    status.write_text(f'print({json.dumps(said)!r})\n')
    return f'''
[[interaction.targets]]
name = "Canary"
topic_id = {topic}
{OF_TARGET}[interaction.{SLOT}_foreground]
worker_command = {command()}
interaction_direct = true
[interaction.{SLOT}_foreground.transport]
command = {json.dumps([sys.executable, str(status)])}
source = {{ kind = "body", being_ref = "{being}", embodiment_id = "{body}" }}
timeout_seconds = 5
'''


def native_server(home):
    """The harness that the Topic was made with has here a server of its own."""
    (home / '.codex').mkdir()
    (home / '.codex/config.toml').write_text('[mcp_servers.mail]\ncommand = "mail"\n')
