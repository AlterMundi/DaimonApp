"""The journey round trip fails when the expected conversation or original is wrong."""
import collections
import json
import unittest
from unittest import mock

import continuity_observation
from continuity_observation import check_expected
from questions_io import Journey


def restored(**topics):
    return {(100, int(t[1:])): collections.Counter(refs) for t, refs in topics.items()}


class ExpectedOriginals(unittest.TestCase):
    def test_clean(self):
        check_expected(restored(t7=['telegram:1'], t8=['telegram:2']), [(100, 7, 1), (100, 8, 2)], {(100, 7), (100, 8)})

    def test_an_expected_conversation_missing_after_restore_fails(self):
        with self.assertRaises(AssertionError):
            check_expected(restored(t7=['telegram:1']), [(100, 7, 1)], {(100, 7), (100, 8)})

    def test_an_original_found_once_in_the_wrong_conversation_fails(self):
        with self.assertRaises(AssertionError):
            check_expected(restored(t7=[], t8=['telegram:1']), [(100, 7, 1)], {(100, 7), (100, 8)})

    def test_a_duplicated_original_fails(self):
        with self.assertRaises(AssertionError):
            check_expected(restored(t7=['telegram:1', 'telegram:1']), [(100, 7, 1)], {(100, 7)})


    def test_a_web_original_is_read_back_once_from_its_conversation(self):
        check_expected(restored(t1=['conversation:a']), [], {(100, 1)}, [(100, 1, 'a')])
        check_expected(restored(t1=[], t9=['conversation:b']), [], {(100, 1)}, [(100, 9, 'b')])

    def test_a_web_original_lost_or_elsewhere_fails(self):
        for state, web in ((restored(t1=[]), [(100, 1, 'a')]), (restored(t9=['conversation:a']), [(100, 1, 'a')]),
                           (restored(t1=['conversation:b', 'conversation:b']), [(100, 1, 'b')]),
                           (restored(t1=['conversation:b']), [(None, None, 'b')])):
            with self.assertRaises(AssertionError):
                check_expected(state, [], set(), web)


class JourneyClose(unittest.TestCase):
    """The common close, driven through Journey.close itself."""

    def journey(self):
        j = Journey('/nonexistent/telecodex', 'continuity-close-test')
        j.config.write_text('[interaction]\nhuman_id=100\nchat_id=100\ntopic_id=1\n')
        j.started = True  # Its receiver ran: a store is owed.
        return j

    def test_a_lost_store_fails_the_close(self):
        j = self.journey()
        with self.assertRaises(AssertionError) as caught:
            j.close()
        self.assertIn('journey store missing', str(caught.exception))

    def test_the_web_client_registers_what_the_receiver_accepted(self):
        j = self.journey()
        try:
            body = {'id': 'a', 'binding': '0' * 64, 'text': 'hello'}
            j.record_web_input('input submit-human ' + json.dumps(body), {'id': 'a', 'state': 'queued'})
            # The client reads the binding of conversation 8 and selects it.
            j.record_web_input('presentation list 0 0', {'binding': '8' * 64,
                               'entry_binding': [100, {'chat_id': 100, 'thread_id': 8}, 3, None]})
            j.record_web_input('input submit ' + json.dumps({**body, 'id': 'b', 'binding': '8' * 64, 'target': 'claude'}),
                               {'id': 'b'})
            j.record_web_input('input submit ' + json.dumps({**body, 'id': 'c'}), None)  # refused: not accepted
            j.record_web_input('input submit ' + json.dumps({**body, 'id': 'd'}),
                               {'id': 'd', 'phase': 'journaled'})  # the other engine's
            self.assertEqual(j.web_originals, [(100, 1, 'a'), (100, 8, 'b')])
        finally:
            j.started = False
            j.close()

    def test_a_selected_web_original_restored_in_the_other_conversation_fails_the_close(self):
        j = self.journey()
        (j.root / 'state.sqlite').write_bytes(b'')
        j.record_web_input('presentation list 0 0', {'binding': '8' * 64,
                           'entry_binding': [100, {'chat_id': 100, 'thread_id': 8}, 3, None]})
        j.record_web_input('input submit ' + json.dumps({'id': 'b', 'binding': '8' * 64, 'text': 'x', 'target': 'claude'}),
                           {'id': 'b'})
        # Both conversations come back; the original once, in the entry (1), not in 8.
        with mock.patch.object(continuity_observation, 'round_trip',
                               lambda binary, store, sent, archive=None, web=(): check_expected(
                                   restored(t1=['conversation:b'], t8=[]), sent, {(100, 1), (100, 8)}, web)):
            with self.assertRaises(AssertionError) as caught:
                j.close()
        self.assertIn('another conversation', str(caught.exception))

    def test_an_omitted_web_only_conversation_fails_the_close(self):
        j = self.journey()
        (j.root / 'state.sqlite').write_bytes(b'')
        j.record_web_input('input submit ' + json.dumps({'id': 'a', 'binding': '0' * 64, 'text': 'x'}), {'id': 'a'})

        def exporter_that_omits_everything(binary, *args):
            return {'ok': True}  # snapshot and export succeed, no bundle written
        with mock.patch.object(continuity_observation, '_run', exporter_that_omits_everything):
            with self.assertRaises(AssertionError) as caught:
                j.close()
        self.assertIn('expected conversation missing', str(caught.exception))


if __name__ == '__main__':
    unittest.main()
