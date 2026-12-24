"""dedupe_backups.py on synthetic backups: what it joins, and what it never touches."""
import contextlib
import hashlib
import io
import os
import pathlib
import shutil
import sqlite3
import tempfile
import unittest

import dedupe_backups

BACKUPS = [f'backup-2026122{n}0930-core-core-x' for n in range(5)]


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.state = pathlib.Path(held.name) / 'daimon-t60'
        core = self.state / 'core'
        (core / 'workspace/sub').mkdir(parents=True)
        for path, text in (('workspace/big', b'a' * 50000), ('workspace/twin', b'a' * 50000), ('workspace/sub/other', b'b' * 50000),
                           ('workspace/small', b'c'), ('workspace/notes.db', b'd' * 50000), ('outside', b'a' * 50000)):
            (core / path).write_bytes(text)
        for path in ('core.sqlite', 'workspace/store-of-a-project'):
            with contextlib.closing(sqlite3.connect(core / path)) as db:
                db.execute('CREATE TABLE t(x)')
                db.execute('INSERT INTO t VALUES(?)', ('x' * 40000,))
                db.commit()
        for path in ('workspace/big', 'workspace/twin'):
            os.utime(core / path, ns=(10 ** 18, 10 ** 18))
        for name in BACKUPS:
            shutil.copytree(core, self.state / name)
        # One old backup has other bytes, of the same size, date and mode.
        changed = self.state / BACKUPS[1] / 'workspace/sub/other'
        before = changed.stat()
        changed.write_bytes(b'z' * 50000)
        os.utime(changed, ns=(before.st_atime_ns, before.st_mtime_ns))

    def files(self):
        return {str(p.relative_to(self.state)): p for p in self.state.rglob('*') if p.is_file()}

    def seen(self):
        return {n: (hashlib.sha256(p.read_bytes()).digest(), p.stat().st_mode, p.stat().st_mtime_ns) for n, p in self.files().items()}

    def run_it(self, apply=True):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            dedupe_backups.dedupe(self.state, apply)
        return out.getvalue()

    def test_the_old_backups_share_what_is_the_same_and_nothing_changes_in_any_of_them(self):
        before = self.seen()
        self.assertIn('5 files to link', out := self.run_it(apply=False), out)
        self.assertEqual({p.stat().st_nlink for p in self.files().values()}, {1})
        self.run_it()
        self.assertEqual(self.seen(), before)
        inode = lambda b, f: (self.state / BACKUPS[b] / 'workspace' / f).stat().st_ino  # noqa: E731
        for name in ('big', 'twin'):
            self.assertEqual(len({inode(b, name) for b in range(3)}), 1)
        self.assertNotEqual(inode(0, 'big'), inode(0, 'twin'), 'two files of one backup')
        self.assertIn(' 0 files linked', self.run_it())

    def test_the_newest_two_the_live_core_and_every_store_stay_apart(self):
        self.run_it()
        for name, path in self.files().items():
            alone = name.startswith(('core/', *BACKUPS[-2:])) or '/workspace/' not in name or name.endswith(('store-of-a-project', 'notes.db', 'small'))
            if alone:
                self.assertEqual(path.stat().st_nlink, 1, name)
        self.assertEqual(sum(p.stat().st_nlink > 1 for p in self.files().values()), 3 + 3 + 2)

    def test_the_next_backup_lets_one_more_be_joined(self):
        self.run_it()
        shutil.copytree(self.state / 'core', self.state / 'backup-202612250930-core-core-y')
        self.run_it()
        self.assertEqual([(self.state / b / 'workspace/big').stat().st_nlink for b in BACKUPS], [4, 4, 4, 4, 1])

    def test_a_file_with_the_name_it_uses_for_its_link_stays(self):
        mine = self.state / BACKUPS[1] / 'workspace/big.dedupe-tmp'
        mine.write_text('of the person')
        before = self.seen()
        self.assertIn(' 4 files linked', self.run_it())
        self.assertEqual(self.seen(), before)
        self.assertEqual(mine.read_text(), 'of the person')
        self.assertEqual((self.state / BACKUPS[1] / 'workspace/big').stat().st_nlink, 1)

    def test_a_workspace_that_is_a_link_are_left_alone(self):
        for name in BACKUPS[:3]:
            shutil.rmtree(self.state / name / 'workspace')
            (self.state / name / 'workspace').symlink_to(self.state / 'core/workspace')
        self.run_it()
        self.assertEqual({p.stat().st_nlink for p in (self.state / 'core').rglob('*') if p.is_file()}, {1})


if __name__ == '__main__':
    unittest.main()
