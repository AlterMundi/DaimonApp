"""The traffic of the bot as the Sessions page shows it, read when it is asked for.

What it means for a sending, and what of it is an incident, is of `alerts/meter.py`.
"""
from pathlib import Path
import sqlite3
import time

from alerts.being import ProviderUnavailable
from alerts.meter import Journal
from alerts.private import read_json


class Traffic:
    def __init__(self, config, provider, health=None):
        self.provider = provider
        self.journal = Journal(config, provider, health)
        self.holds = max(30, 2 * self.journal.settings.get('interval_seconds', 10))
        self.meter_path = Path(config['state_dir']) / 'traffic/view.json'

    def metered(self):
        """What the meter found at its last look. Of one that does not look any more nothing is known: that is not that
        nothing stops a sending."""
        try:
            value = read_json(self.meter_path)
            if value['observed_at'] is not None and time.time() - value['observed_at'] <= self.holds:
                return value
        except (OSError, ValueError, KeyError, TypeError):
            pass
        return {'cooldown': {'state': 'unknown', 'methods': []}, 'alerts_state': 'unavailable'}

    def snapshot(self):
        try:
            return self.read()
        except (OSError, ValueError, KeyError, TypeError, sqlite3.Error, ProviderUnavailable):
            return {**self.metered(), 'state': 'unavailable', 'observed_at': time.time(), 'error': 'capture_unavailable'}

    def read(self):
        now = time.time()
        with self.journal.reading() as db:
            settings = dict(db.execute('SELECT key,value FROM settings'))
            def query(sql, parameters=()):
                return [dict(r) for r in db.execute(sql, parameters)]
            total = query('''SELECT COUNT(*) AS requests,COALESCE(SUM(request_bytes),0) AS request_bytes,
                COALESCE(SUM(response_bytes),0) AS response_bytes,
                COALESCE(SUM(CASE WHEN outcome='response' AND (http_status=429 OR api_error=429) THEN 1 ELSE 0 END),0) AS rate_limited,
                COALESCE(SUM(outcome='deferred_local'),0) AS deferred_local,
                COALESCE(SUM(outcome='in_flight'),0) AS in_flight,
                COALESCE(SUM(CASE WHEN (outcome='response' AND http_status>=500) OR outcome='upstream_unknown' THEN 1 ELSE 0 END),0) AS failures,
                COALESCE(SUM(source='unknown'),0) AS unknown_source,
                COALESCE(SUM(topic_id IS NULL),0) AS unknown_topic,
                COALESCE(SUM(metadata_complete=0),0) AS incomplete,
                MAX(finished) AS last_completed FROM requests WHERE started>=?''', (now-86400,))[0]
            sources = query('''SELECT source,method,COUNT(*) AS requests,
                SUM(CASE WHEN outcome='response' AND (http_status=429 OR api_error=429) THEN 1 ELSE 0 END) AS rate_limited
                FROM requests WHERE started>=? GROUP BY source,method ORDER BY COUNT(*) DESC LIMIT 20''', (now-86400,))
            minute = query('''SELECT CAST(started/60 AS INTEGER)*60 AS at,COUNT(*) AS requests,
                SUM(CASE WHEN outcome='response' AND (http_status=429 OR api_error=429) THEN 1 ELSE 0 END) AS rate_limited
                FROM requests WHERE started>=? GROUP BY CAST(started/60 AS INTEGER) ORDER BY 1''', (now-3600,))
            recent = db.execute('SELECT COUNT(*) FROM requests WHERE started>=?', (now-300,)).fetchone()[0]
            topic_counts = query('''SELECT chat_id,topic_id,COUNT(*) AS requests,
                SUM(CASE WHEN outcome='response' AND (http_status=429 OR api_error=429) THEN 1 ELSE 0 END) AS rate_limited
                FROM requests WHERE started>=? GROUP BY chat_id,topic_id ORDER BY COUNT(*) DESC''', (now-86400,))
        # Receiving-owned labels only. No raw chat/topic IDs or unrelated titles leave this projection.
        names = {(r['chat_id'], r['thread_id']): r['session_title'] or 'Untitled conversation'
                 for r in self.provider.bindings()}
        topics = [{'name': names[(r['chat_id'], r['topic_id'])], 'requests': r['requests'],
                   'rate_limited': r['rate_limited']} for r in topic_counts if (r['chat_id'], r['topic_id']) in names][:12]
        health = self.journal.health()
        dropped = max(int(settings.get('dropped_records', 0)), health['dropped_records'] if health else 0)
        return {**self.metered(), 'state': 'available' if health else 'degraded', 'observed_at': now,
                'capture_started': float(settings['capture_started']), 'totals': total,
                'requests_last_5m': recent, 'sources': sources, 'topics': topics, 'minutes': minute,
                'dropped_records': dropped, 'meter_healthy': bool(health)}
