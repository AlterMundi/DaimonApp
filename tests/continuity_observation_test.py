"""The journey round trip fails when the expected conversation or original is wrong."""
import collections
import unittest

from continuity_observation import check_expected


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


if __name__ == '__main__':
    unittest.main()
