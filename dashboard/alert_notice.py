"""Plain human alert notices and their routing policy over a data lexicon.

Every language, subject and the owner of each problem code live in
alert_lexicon.json; this module is generic over it. A notice says what is
affected, the consequence and whether the human needs to do anything.
Producer summaries, actions, identifiers and codes never enter it: they stay in
the Sessions diagnostic disclosure and in the daimon report.
"""
import json
from pathlib import Path
import re

LEXICON_PATH = Path(__file__).with_name('alert_lexicon.json')
LANGUAGE_KEYS = {'subjects', 'open', 'headline', 'resolved', 'consequences', 'human_next',
                 'daimon_next', 'work_preserved', 'work_unconfirmed',
                 'card_title', 'card_pointer', 'card_pointer_other'}


class Notices:
    def __init__(self, data, language=None):
        self.default = data['default_language']
        self.languages = data['languages']
        policy = data['policy']
        self.human_codes = frozenset(policy['human_action_codes'])
        self.human_severities = frozenset(policy['daimon_owned_human_severities'])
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

    def owner(self, projection):
        return 'human' if projection.get('problem_code') in self.human_codes else 'daimon'

    def notify_human(self, projection):
        """Human-actionable incidents, or daimon-owned ones severe enough to affect the human."""
        return self.owner(projection) == 'human' or projection['severity'] in self.human_severities

    def subject(self, projection):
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
        code = projection['problem_code']
        consequence = words['consequences'].get(code, words['consequences']['default'])
        following = (words['human_next'].get(code, words['human_next']['default'])
                     if self.owner(projection) == 'human' else words['daimon_next'])
        return '\n'.join((words['open'].format(**names), f'{consequence} {preserved}', following))

    def card(self, projection):
        """Plain title and description of a human-actionable incident's Questbook card."""
        words = self.languages[self.language]
        code = projection['problem_code']
        preserved = words['work_preserved'] if projection['work_preserved'] else words['work_unconfirmed']
        description = '\n\n'.join((
            f"{words['consequences'].get(code, words['consequences']['default'])} {preserved}",
            words['human_next'].get(code, words['human_next']['default'])))
        return words['card_title'].format(**self.names(projection)), description

    def headline(self, projection):
        """One line for attention cards: what is affected and whether the human must act."""
        words = self.languages[self.language]
        subject = words['subjects'][self.subject(projection)]
        names = {'subject': subject, 'Subject': subject[:1].upper() + subject[1:]}
        code = projection.get('problem_code')
        following = (words['human_next'].get(code, words['human_next']['default'])
                     if self.owner(projection) == 'human' else words['daimon_next'])
        return f"{words['headline'].format(**names)} {following}"


def load(language=None):
    return Notices(json.loads(LEXICON_PATH.read_text(encoding='utf-8')), language)
