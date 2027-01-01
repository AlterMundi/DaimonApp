"""What of the alerts concerns the person, in one sign and a number."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from dashboard.menu_attention import attention, attention_projection
from alerts.private import read_json


def view(severity=None):
    return dict(state='available', observer_state='healthy', incidents=[] if severity is None else [
        {'projection':{'severity':severity,'processing_state':'open'},'acknowledgments':[],'person_alert':'a'*32}])


class MenuTests(unittest.TestCase):
    def test_web_only_operator_refuses_before_reading_any_receiver_or_token(self):
        from dashboard.operator import main
        with tempfile.TemporaryDirectory() as tmp:
            config=Path(tmp)/'web.toml'
            config.write_text('application_id="c82669c5-30fd-4bd1-9dc9-3be7f8a3ede1"\n')
            with patch.object(sys,'argv',['operator','--config',str(config),'publish-menu']),patch('dashboard.operator.Telegram') as telegram:
                with self.assertRaisesRegex(SystemExit,'no Telegram menu'):main()
                telegram.assert_not_called()

    def test_severity_ack_history_and_unknown(self):
        self.assertEqual(attention(view()), 'clear')
        self.assertEqual(attention(view('critical')), 'error')
        self.assertEqual(attention(view('warning')), 'warning')
        # What the receiver does not mark is the daimon's, or was seen: no symbol and no count.
        v = view('critical'); v['incidents'][0]['person_alert'] = None
        self.assertEqual(attention(v), 'clear')
        self.assertEqual(attention_projection(v)['count'], 0)
        self.assertEqual(attention(dict(view(), state='unavailable')), 'unknown')
        self.assertEqual(attention(dict(view(), truncated=True)), 'unknown')
        # What is known to be wrong is said, however the observer is; only without any is it not known.
        for state in ('degraded', 'unobserved'):
            self.assertEqual(attention(dict(view('warning'), observer_state=state)), 'warning')
            self.assertEqual(attention(dict(view(), observer_state=state)), 'unknown')


if __name__ == '__main__': unittest.main()
