"""Plain human alert notices and their routing policy over a data lexicon.

Every language, subject and the owner of each problem code live in
lexicon.json; this module is generic over it. A notice says what is
affected, the consequence and whether the human needs to do anything.
Producer summaries, actions, identifiers and codes never enter it: they stay in
the Sessions diagnostic disclosure and in the daimon report.
"""
import copy
import json
from pathlib import Path
import re

LEXICON_PATH = Path(__file__).with_name('lexicon.json')
LANGUAGE_KEYS = {'subjects', 'open', 'headline', 'resolved', 'consequences', 'human_next',
                 'daimon_next', 'work_preserved', 'work_unconfirmed',
                 'card_title', 'card_pointer', 'card_pointer_other', 'channel_consequence', 'channel_next', 'outage'}


class Notices:
    def __init__(self, data, language=None, channel=()):
        self.default = data['default_language']
        self.languages = data['languages']
        policy = data['policy']
        self.human_codes = frozenset(policy['human_action_codes'])
        self.human_severities = frozenset(policy['daimon_owned_human_severities'])
        # What the daimon hears of incidents by: the lexicon's, and those the owner's settings add.
        self.channels = [re.compile(pattern) for pattern in (*policy.get('daimon_channel', ()), *channel)]
        self.subjects = [(re.compile(row['match']), row['key']) for row in data['subjects']]
        keys = {key for _, key in self.subjects} | {'default'}
        for name, words in self.languages.items():
            if (set(words) != LANGUAGE_KEYS or set(words['subjects']) != keys
                    or 'default' not in words['consequences'] or 'default' not in words['human_next']
                    or not all(re.search(r'\{[Ss]ubject\}', words[key])
                               for key in ('open', 'headline', 'resolved', 'card_title'))):
                raise ValueError(f'Incomplete alert lexicon language: {name}')
        if self.default not in self.languages:
            raise ValueError('Alert lexicon default language missing')
        self.language = self.select(language)

    def select(self, requested):
        """Exact tag, then its primary subtag, then the lexicon default."""
        if isinstance(requested, str) and requested:
            tag = requested.strip().lower().replace('_', '-')
            for candidate in (tag, tag.split('-')[0]):
                if candidate in self.languages:
                    return candidate
        return self.default

    def in_language(self, requested):
        """The same policy in the words that a reader asks for, or in these."""
        if not requested:
            return self
        other = copy.copy(self)
        other.language = self.select(requested)
        return other

    def owner(self, projection):
        return 'human' if projection.get('problem_code') in self.human_codes else 'daimon'

    def channel(self, projection):
        """An incident of what brings incidents to the daimon: it cannot be left to the daimon."""
        return (self.owner(projection) == 'daimon'
                and any(pattern.search(projection.get('incident_id', '')) for pattern in self.channels))

    def notify_human(self, projection):
        """Human-actionable incidents, daimon-owned ones severe enough to affect the human, or the daimon's channel."""
        return (self.owner(projection) == 'human' or projection['severity'] in self.human_severities
                or self.channel(projection))

    def subject(self, projection):
        if self.channel(projection):
            return 'attention'
        text = ' '.join(str(projection.get(key, '')) for key in ('producer_id', 'phase', 'resource_ref', 'problem_code'))
        return next((key for pattern, key in self.subjects if pattern.search(text)), 'default')

    def names(self, projection):
        subject = self.languages[self.language]['subjects'][self.subject(projection)]
        return {'subject': subject, 'Subject': subject[:1].upper() + subject[1:]}

    def render(self, projection, card=None):
        """card: 'own' or 'other' when a confirmed Questbook card already carries the details."""
        words = self.languages[self.language]
        names = self.names(projection)
        preserved = words['work_preserved'] if projection['work_preserved'] else words['work_unconfirmed']
        if projection['processing_state'] == 'resolved':
            return '\n'.join((words['resolved'].format(**names), preserved))
        if card in ('own', 'other'):
            # The card holds the consequence and the action; the notice only points to it.
            return '\n'.join((words['open'].format(**names),
                              words['card_pointer' if card == 'own' else 'card_pointer_other']))
        told = self.told(projection)
        return '\n'.join((words['open'].format(**names), told['meaning'], told['next']))

    def told(self, projection):
        """An open incident for its reader: what is affected, what it means for them, and who does what next."""
        words = self.languages[self.language]
        consequence = words['channel_consequence'] if self.channel(projection) else self.consequence(projection)
        preserved = words['work_preserved'] if projection['work_preserved'] else words['work_unconfirmed']
        return {'title': words['headline'].format(**self.names(projection)),
                'meaning': f'{consequence} {preserved}', 'next': self.following(projection)}

    def outage(self, waiting):
        """That the alerts do not arrive by the conversation (sender.py), how many wait, and where they are seen."""
        return self.languages[self.language]['outage'].format(waiting=waiting)

    def consequence(self, projection):
        """By phase before code: Alerts takes a closed list of codes, and a phase can say more than one of them."""
        words = self.languages[self.language]['consequences']
        return next((words[key] for key in (projection.get('phase'), projection['problem_code']) if key in words),
                    words['default'])

    def following(self, projection):
        """Who does what next."""
        words = self.languages[self.language]
        if self.owner(projection) == 'human':
            return words['human_next'].get(projection['problem_code'], words['human_next']['default'])
        return words['channel_next' if self.channel(projection) else 'daimon_next']

    def card(self, projection):
        """Plain title and description of a human-actionable incident's Questbook card."""
        words = self.languages[self.language]
        code = projection['problem_code']
        preserved = words['work_preserved'] if projection['work_preserved'] else words['work_unconfirmed']
        description = '\n\n'.join((
            f"{self.consequence(projection)} {preserved}",
            words['human_next'].get(code, words['human_next']['default'])))
        return words['card_title'].format(**self.names(projection)), description

    def headline(self, projection):
        """One line for attention cards: what is affected and whether the human must act."""
        words = self.languages[self.language]
        subject = words['subjects'][self.subject(projection)]
        names = {'subject': subject, 'Subject': subject[:1].upper() + subject[1:]}
        return f"{words['headline'].format(**names)} {self.following(projection)}"


def load(language=None, channel=()):
    return Notices(json.loads(LEXICON_PATH.read_text(encoding='utf-8')), language, channel)
