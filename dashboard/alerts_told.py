"""What is wrong, as who watches the alerts of this being left it written (`alerts/`).

The web decides nothing of it. It reads it and, for the Sessions page, tells the service
what the person saw.
"""
from pathlib import Path
import time

from alerts.being import has_bot
from alerts.client import AlertsUnavailable, Client, identifier, private_token
from alerts.private import read_json
from alerts.receiver import journal_binding, looked
from alerts.sender import notices_for


class Told:
    def __init__(self, config, provider):
        self.config, self.provider = config, provider
        self.client = Client(config['alerts'])
        self.scope = identifier(config['alerts']['receiving_scope'])
        self.notices = notices_for(config, provider)
        self.path = Path(config['state_dir']) / 'alerts/person.json'
        token = ''
        if has_bot(provider) and getattr(provider, 'telegram_split', None) is None:
            token = private_token(provider.receiver['telegram']['bot_token_file'])
        self.token, self.binding = token, journal_binding(self.client, config, provider, token)

    def assert_binding(self):
        self.provider.assert_binding()
        self.client.assert_binding()
        if self.token and private_token(self.provider.receiver['telegram']['bot_token_file']) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def snapshot(self):
        return {**looked(self.config), 'person': self.for_person()}

    def for_person(self, language=None):
        """What is wrong now that concerns the person. What is old, or cannot be read, is not known."""
        try:
            written = read_json(self.path)
            left = (written['valid_until'] or 0) - time.time()
            at, said = written['observed_at'], written['alerts'][self.notices.in_language(language).language]
        except (OSError, ValueError, KeyError, TypeError):
            left, at, said = 0, None, []
        known = left > 0
        return {'schema': 'daimon.gateway-alerts/v1', 'state': 'known' if known else 'unknown', 'observed_at': at,
                'valid_for': left if known else None, 'alerts': said if known else []}

    def acknowledge(self, producer, incident, request_id):
        """What the person saw. It counts where it is shown from the next look of who watches."""
        self.assert_binding()
        route = f'/v1/incidents/{identifier(producer)}/{identifier(incident)}'
        value = self.client.call('GET', route, 'Incident')['projection']
        if value['receiving_scope'] != self.scope or value['producer_id'] != producer or value['incident_id'] != incident:
            raise AlertsUnavailable('incident_binding_mismatch')
        return self.client.call('PUT', route + '/acknowledgments/' + identifier(request_id), 'Acknowledgment', {})
