"""What of the alerts concerns the person, in one sign and a number, for the Sessions page and the launcher."""
SYMBOLS = {'clear':'', 'info':'🔵', 'warning':'🟠', 'error':'🔴', 'unknown':'⚪'}


def concern(view):
    """What concerns the person now. Of a look that is old or failed it is not known: what it says is of before."""
    return [row['projection'] for row in view.get('incidents', []) if row.get('person_alert')] if view.get('state') == 'available' else []


def attention(view):
    """Of what concerns the person, which the receiver marked (`person_alert`): what the daimon handles
    has no symbol and no count here."""
    ranks = {'info': 1, 'warning': 2, 'error': 3, 'critical': 3}
    pending = concern(view)
    rank = max((ranks.get(p['severity'], 0) for p in pending), default=0)
    # What is known to be wrong is said first; whether the observer is well is for when nothing is.
    if rank:
        return {1:'info', 2:'warning', 3:'error'}[rank]
    if view.get('state') != 'available' or view.get('observer_state') != 'healthy' or view.get('truncated'):
        return 'unknown'
    return 'clear'


def attention_projection(view, notices=None):
    """One safe, authenticated attention projection for menu, launcher and Sessions.

    Summaries are the human's plain lexicon headline; the producer's own summary
    stays in the diagnostic incident disclosure.
    """
    if notices is None:
        from alerts.notice import load
        notices = load()
    level = attention(view)
    pending = concern(view)
    ranks = {'critical':4, 'error':3, 'warning':2, 'info':1}
    pending.sort(key=lambda p: ranks.get(p['severity'], 0), reverse=True)
    return {'schema':'telecodex.alert-attention/v1', 'level':level, 'symbol':SYMBOLS[level],
            'count':len(pending), 'observed_at':view.get('observed_at'),
            'summaries':[{'symbol':SYMBOLS['error' if p['severity'] in ('error','critical') else p['severity']],
                          'summary':notices.headline(p)} for p in pending[:3]]}
