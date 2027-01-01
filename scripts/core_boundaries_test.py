#!/usr/bin/env python3
"""The count of what is left of the old engine (scripts/core_boundaries.py)."""
import unittest

from core_boundaries import left

LIST = """names = 'old engine'
code = ["src"]
[[left]]
name = "a key"
trace = 'old engine.*key'
in = ["src"]
lines = {lines}
needed_by = "the release before"
ends = "{ends}"
"""


class Case(unittest.TestCase):
    def wrong(self, text, lines=1, ends='the next one', base=None):
        files = {'src/a.rs': text, 'docs/b.md': 'the old engine'}
        return left(LIST.format(lines=lines, ends=ends), files.__getitem__, files, base)

    def test_each_line_is_of_an_entry_and_no_count_grows(self):
        key = '// the old engine reads this key\n'
        self.assertEqual(self.wrong(key), [])
        [more] = self.wrong(key * 2)
        self.assertIn('it only goes down', more)
        [less] = self.wrong('')
        self.assertIn('lower it', less)
        [other] = self.wrong(key + 'let old = "old engine";\n')
        self.assertIn('src/a.rs:2 is of no entry', other)
        [endless] = self.wrong(key, ends='')
        self.assertIn('when it ends', endless)
        [grew] = self.wrong(key * 2, lines=2, base=LIST.format(lines=1, ends='x'))
        self.assertIn('grew from 1 to 2', grew)
        [new] = self.wrong(key, base="names = 'x'\nleft = []\n")
        self.assertIn('grew from 0 to 1', new)


if __name__ == '__main__':
    unittest.main()
