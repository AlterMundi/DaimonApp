"""A Gateway refusal of an original that left no journal row is "not sent"; no models."""
import json
import os
from pathlib import Path
import socket
import sqlite3
import sys
import tempfile
import threading
import unittest
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from dashboard.provider import OwnerControlRefused, Provider, ProviderUnavailable, SubmissionRefused, control

REASON='The private Claude route currently accepts plain text'
IDENT='3b9c1d5e-2f4a-4c8b-9d1e-7a6b5c4d3e2f'


class FakeOwner:
    def __init__(self,root,reply):
        os.chmod(root,0o700)
        self.path=str(Path(root)/'control.sock')
        self.server=socket.socket(socket.AF_UNIX);self.server.bind(self.path);os.chmod(self.path,0o600)
        self.server.listen(1);self.reply=reply;self.seen=[]
        self.thread=threading.Thread(target=self.serve,daemon=True);self.thread.start()
    def serve(self):
        connection,_=self.server.accept()
        with connection:
            data=b''
            while b'\n' not in data:data+=connection.recv(4096)
            self.seen.append(json.loads(data))
            connection.sendall(json.dumps(self.reply).encode()+b'\n')
    def close(self):self.server.close()


def journal(path,rows):
    with sqlite3.connect(path) as db:
        db.execute('CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL)')
        db.executemany('INSERT INTO conversation_inputs VALUES(?,?)',rows)


def provider(db_path,refusal):
    value=Provider.__new__(Provider)
    value.receiver={'db_path':db_path};value.human=7
    def presentation(command):raise refusal
    value.presentation=presentation
    return value


def body():return {'binding':'a'*64,'id':IDENT,'text':'hello'}


class SubmitRefusal(unittest.TestCase):
    def test_owner_refusal_keeps_its_reason(self):
        with tempfile.TemporaryDirectory() as root:
            owner=FakeOwner(root,{'ok':False,'error':REASON})
            try:
                with self.assertRaises(OwnerControlRefused) as caught:control(owner.path,None,'input submit {}')
            finally:owner.close()
            self.assertEqual(caught.exception.reason,REASON)
            self.assertIsInstance(caught.exception,ProviderUnavailable)

    def test_refusal_without_journal_row_is_not_sent(self):
        with tempfile.TemporaryDirectory() as root:
            path=str(Path(root)/'journal.sqlite3');journal(path,[])
            with self.assertRaises(SubmissionRefused) as caught:
                provider(path,OwnerControlRefused(REASON)).conversation_input_submit(body())
            self.assertEqual(caught.exception.reason,REASON)

    def test_refusal_with_journal_row_stays_unconfirmed(self):
        with tempfile.TemporaryDirectory() as root:
            path=str(Path(root)/'journal.sqlite3');journal(path,[(IDENT,7)])
            with self.assertRaises(ProviderUnavailable) as caught:
                provider(path,OwnerControlRefused(REASON)).conversation_input_submit(body())
            self.assertNotIsInstance(caught.exception,SubmissionRefused)

    def test_refusal_without_reason_stays_unconfirmed(self):
        with tempfile.TemporaryDirectory() as root:
            path=str(Path(root)/'journal.sqlite3');journal(path,[])
            with self.assertRaises(ProviderUnavailable) as caught:
                provider(path,OwnerControlRefused(None)).conversation_input_submit(body())
            self.assertNotIsInstance(caught.exception,SubmissionRefused)


if __name__=='__main__':unittest.main()
