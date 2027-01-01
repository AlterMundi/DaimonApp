"""What of the alerts concerns the person, in one sign and a number."""
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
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

    def test_the_menu_of_a_bot_that_the_gateway_has_is_read_written_and_put_back(self):
        from dashboard import operator
        menus, asked, prints = [{'type': 'commands'}], [], 'f' * 64
        def control(path, envelope):
            request = envelope['sessions_telegram']
            asked.append((path, request['operation']))
            if request == {'operation': 'status'}:
                return {'id': 123, 'username': 'TestBot', 'has_main_web_app': False, 'credential_fingerprint': prints}
            self.assertEqual(request['credential_fingerprint'], prints)
            if request['operation'] == 'menu_write':
                menus.append(request['menu'])
            return {'ok': True, 'result': menus[-1]}
        with tempfile.TemporaryDirectory() as tmp:
            receiver, config = Path(tmp) / 'receiver.toml', Path(tmp) / 'web.toml'
            receiver.write_text('[session_control]\nhuman_id=100\nsocket_path="/fictional/control.sock"\n')
            config.write_text(f'origin="https://example.test"\nbot_id=123\nbot_username="TestBot"\nstate_dir="{tmp}/state"\n'
                              f'receiver_config="{receiver}"\ntelegram_split_binding="/fictional/split.json"\n')
            provider = SimpleNamespace(human=100, assert_binding=lambda: None, telegram_split={'credential_fingerprint': prints, 'legacy_receiver_sha256': 'a' * 64},
                            receiver={'session_control': {'socket_path': '/fictional/control.sock'}})
            def run(operation):
                with patch.object(sys, 'argv', ['operator', '--config', str(config), operation]), patch.object(operator, 'Being', return_value=provider), \
                        patch.object(operator, 'control', control):
                    operator.main()
            run('inspect-menu')
            self.assertEqual(len(menus), 1)
            run('publish-menu')
            self.assertEqual(menus[-1]['type'], 'web_app')
            run('restore-menu')
            self.assertEqual(menus[-1], {'type': 'commands'})
            self.assertEqual({path for path, _ in asked}, {'/fictional/control.sock'})
            prints = 'e' * 64
            with self.assertRaisesRegex(SystemExit, 'unconfirmed'): run('inspect-menu')

    def test_severity_ack_history_and_unknown(self):
        self.assertEqual(attention(view()), 'clear')
        self.assertEqual(attention(view('critical')), 'error')
        self.assertEqual(attention(view('warning')), 'warning')
        # What the receiver does not mark is the daimon's, or was seen: no symbol and no count.
        v = view('critical'); v['incidents'][0]['person_alert'] = None
        self.assertEqual(attention(v), 'clear')
        self.assertEqual(attention_projection(v)['count'], 0)
        self.assertEqual(attention(dict(view(), state='unavailable')), 'unknown')
        for state in ('stale', 'unavailable'):
            self.assertEqual([attention_projection(dict(view('critical'), state=state))[key] for key in ('level', 'count')], ['unknown', 0])
        self.assertEqual(attention(dict(view(), truncated=True)), 'unknown')
        # What is known to be wrong is said, however the observer is; only without any is it not known.
        for state in ('degraded', 'unobserved'):
            self.assertEqual(attention(dict(view('warning'), observer_state=state)), 'warning')
            self.assertEqual(attention(dict(view(), observer_state=state)), 'unknown')


if __name__ == '__main__': unittest.main()
