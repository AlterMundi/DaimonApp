"""A body of the being that is a conversation of the new core (`/we`), for j_matrix.py: the production entry on a real harness's adapter, with
that body's grant, and what the old engine's configuration calls the body. Which harness it is matters to no scenario, so it is named only here."""
import contextlib
import pathlib

from routes import entry_adapter
from topic_rows import Topic, listed, matrix_body

ASKED = 'codex-body'  # the embodiment that matrix_body's grant is of
WORKER = 'claude'  # the body, as the app and the operator's command name it


def gateway(conversation, asked, own):
    """The Gateway's own settings: which conversation the body is, how its host is reached, and the body that asks for the app."""
    return (f'\n[interaction.{WORKER}_foreground]\nworker_command = ["/bin/false"]\ninteraction_direct = true\n'
            f'new_core_conversation = "{conversation}"\ntransport = {asked}\ninteraction_origin = {own}\n')


@contextlib.contextmanager
def conversation(bin_dir, key, store):
    """Its entry, and how to give its grant to another body."""
    with matrix_body() as (chosen, _, grant, _), \
            Topic(thread=int(key.split(':')[1]), adapter=lambda root: {**entry_adapter(pathlib.Path(bin_dir), 'codex'), 'mcp_servers': listed(root, chosen)},
                  flag_store=str(store), conversation={'id': key, 'name': 'The body', 'harness': 'codex'}) as t:
        yield t, grant
