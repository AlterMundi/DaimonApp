#!/usr/bin/env python3
"""Tests of the line count of scripts/size_budget.py."""
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import size_budget  # noqa: E402

LIB = '''//! Doc.
mod inner;
#[cfg(test)]
mod checks;

pub fn one() {}

#[cfg(test)]
mod tests {
    #[test]
    fn it() {
        if true {
        }
    }
}

#[cfg(test)]
pub fn seam() {}
pub fn two() {}
'''


class Count(unittest.TestCase):
    def test_test_modules_are_not_product_code(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = pathlib.Path(tmp)
            (src / 'lib.rs').write_text(LIB)
            (src / 'checks.rs').write_text('fn a() {}\nfn b() {}\n')
            (src / 'inner.rs').write_text('fn c() {}\n')
            # mod inner, one, the seam with its attribute, two; and c.
            self.assertEqual(size_budget.count([src]), 6)


if __name__ == '__main__':
    unittest.main()
