"""The former name of DaimonMemoryKit does not come back to this repository."""
import pathlib
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
NAME = 'h' + 'mk'
# Each file by its path, with why it keeps the name.
EXCEPTIONS = {
    # Until the last host starts the renamed alerts observer (step 4 of its move to DMK v4): its alerts are only read.
    'dashboard/alert_lexicon.json': 'the name of a live alerts producer',
    'dashboard/web/app.js': 'the same',
    'tests/dashboard_ui.js': 'the same',
    'docs/core-forward-port.md': 'the ledger of past changes',
    'docs/ecosystem-capability-catalog.md': 'two retired rows, which a later change can delete',
    'docs/native-questions.md': 'what Nicolas confirmed then',
    'docs/telegram-convergence.md': 'the same',
    'dashboard/web/markdown-it.min.js': 'chance letters of a minified library',
}


def git(*args):
    return subprocess.run(['git', '-C', str(ROOT), *args], capture_output=True, text=True).stdout.splitlines()


class RetiredName(unittest.TestCase):
    def test_only_the_listed_files_have_it(self):
        self.assertTrue(git('ls-files', 'README.md'), 'not a Git checkout')
        found = set(git('grep', '-I', '-i', '-l', '--untracked', NAME))
        self.assertEqual(found - set(EXCEPTIONS), set(), 'the former name came back')
        self.assertEqual(set(EXCEPTIONS) - found, set(), 'an exception that is no longer needed')

    def test_no_file_is_called_by_it(self):
        self.assertEqual([n for n in git('ls-files', '--cached', '--others', '--exclude-standard') if NAME in n.lower()], [])


if __name__ == '__main__':
    unittest.main()
